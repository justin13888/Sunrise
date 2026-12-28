import SwiftUI

/// Settings › Keyboard: vim mode, and the way to every key binding.
struct KeyboardSettingsSection: View {
    @Bindable var preferences: KeyboardPreferences
    let editor: KeyBindingEditor

    var body: some View {
        Section(L10n.Account.Keyboard.title) {
            Toggle(L10n.Account.Keyboard.vimMode, isOn: $preferences.vimMode)
                .accessibilityIdentifier("account.vimMode")
            Text(L10n.Account.Keyboard.vimModeCaption(device: Platform.deviceName))
                .font(.caption)
                .foregroundStyle(.muted)
            LabeledContent(L10n.Account.Keyboard.shortcuts) {
                Button(L10n.Account.Keyboard.customize) { editor.isPresented = true }
                    .accessibilityIdentifier("account.keys")
            }
            Text(L10n.Account.Keyboard.shortcutsCaption(
                device: Platform.deviceName, keys: preferences.keymap.shortcutLabel(for: .cheatSheet)
            ))
            .font(.caption)
            .foregroundStyle(.muted)
        }
    }
}

/// The sheet the section's button opens, on the form and not on the section: a
/// section hands its modifiers to every row, and a sheet from each of them
/// closes the others and Settings with them.
struct KeyBindingsPresenter: ViewModifier {
    @Bindable var editor: KeyBindingEditor
    let preferences: KeyboardPreferences

    func body(content: Content) -> some View {
        content
            .sheet(
                isPresented: $editor.isPresented,
                onDismiss: { editor.stop(preferences) },
                content: { KeyBindingsSheet(preferences: preferences, editor: editor) }
            )
            // Settings closed with the sheet still up: the menus must not be
            // left waiting for a key.
            .onDisappear { editor.stop(preferences) }
    }
}

/// Every binding that can be changed, in the `?` sheet's order, each with its
/// keys and the way to change them.
struct KeyBindingsSheet: View {
    let preferences: KeyboardPreferences
    let editor: KeyBindingEditor

    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            List {
                ForEach(KeySection.allCases, id: \.self) { section in
                    let slots = KeySlot.all.filter { $0.isRebindable && $0.action.section == section }
                    if !slots.isEmpty {
                        Section {
                            ForEach(slots, id: \.self) { slot in
                                KeyBindingRow(slot: slot, preferences: preferences, editor: editor)
                            }
                        } header: {
                            Text(section.title).foregroundStyle(.muted)
                        }
                    }
                }
                Section {
                    Text(L10n.Keyboard.Editor.fixedNote).font(.caption).foregroundStyle(.muted)
                    if let error = preferences.errorMessage {
                        Text(error).font(.caption).foregroundStyle(.red)
                    }
                }
            }
            .navigationTitle(L10n.Keyboard.Editor.title)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(L10n.Keyboard.Editor.resetAll) {
                        editor.stop(preferences)
                        preferences.resetAll()
                    }
                    .disabled(preferences.keymap == .standard)
                    .accessibilityIdentifier("keys.resetAll")
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(L10n.Action.done) { dismiss() }
                        .accessibilityIdentifier("keys.done")
                }
            }
        }
        .macSheetFrame(minWidth: 520, minHeight: 520)
    }
}

/// Which binding is being changed, and why the last key tried would not do.
///
/// Kept outside the sheet: SwiftUI may build the sheet's contents again while
/// it is on screen, and tells them they disappeared when it does.
@MainActor
@Observable
final class KeyBindingEditor {
    var isPresented = false
    private(set) var recording: KeySlot?
    /// Whether the key recorded joins the ones the binding has, rather than
    /// replacing them.
    private var isAdding = false
    private(set) var refusal: (slot: KeySlot, why: KeyRefusal)?

    func record(_ slot: KeySlot, adding: Bool, _ preferences: KeyboardPreferences) {
        refusal = nil
        recording = slot
        isAdding = adding
        preferences.isRecording = true
    }

    func stop(_ preferences: KeyboardPreferences) {
        recording = nil
        refusal = nil
        preferences.isRecording = false
    }

    /// A key was pressed. One that will not do leaves the recorder waiting for
    /// another, with the reason under it.
    func heard(_ chord: KeyChord, _ preferences: KeyboardPreferences) {
        guard let slot = recording else { return }
        let current = isAdding ? preferences.keymap.chords(for: slot).filter { $0 != chord } : []
        if let why = preferences.bind(slot, to: current + [chord]) {
            refusal = (slot, why)
            AccessibilityNotification.Announcement(why.explanation).post()
        } else {
            stop(preferences)
        }
    }

    func clear(_ slot: KeySlot, _ preferences: KeyboardPreferences) {
        stop(preferences)
        preferences.clear(slot)
    }

    func reset(_ slot: KeySlot, _ preferences: KeyboardPreferences) {
        stop(preferences)
        if let why = preferences.reset(slot) { refusal = (slot, why) }
    }
}

/// One binding: the command, its keys, and what can be done about them.
private struct KeyBindingRow: View {
    let slot: KeySlot
    let preferences: KeyboardPreferences
    let editor: KeyBindingEditor

    private var chords: [KeyChord] { preferences.keymap.chords(for: slot) }
    private var isRecording: Bool { editor.recording == slot }

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            TrailingRow {
                VStack(alignment: .leading, spacing: 2) {
                    Text(slot.action.title)
                    if let place {
                        Text(place).font(.caption).foregroundStyle(.muted)
                    }
                }
            } trailing: {
                if isRecording {
                    recorder
                } else {
                    keys
                }
            }
            if let refusal = editor.refusal, refusal.slot == slot {
                Label(refusal.why.explanation, systemImage: "exclamationmark.triangle")
                    .font(.caption)
                    .foregroundStyle(.red)
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel(refusal.why.explanation)
                    .accessibilityIdentifier("keys.refusal")
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("keys.\(slot.id)")
    }

    /// Where it works, for one whose command has a key elsewhere too.
    private var place: String? {
        switch slot.scope {
        case .window: L10n.Keyboard.Editor.windowNote
        case .tray: L10n.Keyboard.Editor.trayNote
        case .triage where slot.action.section != .triage: L10n.Keyboard.Editor.triageNote
        default: nil
        }
    }

    private var recorder: some View {
        HStack(spacing: 8) {
            Text(L10n.Keyboard.Editor.press).font(.callout).foregroundStyle(.tint)
            Button { editor.stop(preferences) } label: {
                Text(L10n.Action.cancel).modifier(MinimumTouchTarget())
            }
        }
        .buttonStyle(.borderless)
        .background {
            KeyRecorder(
                heard: { editor.heard($0, preferences) },
                stop: { editor.stop(preferences) }
            )
            .accessibilityHidden(true)
        }
    }

    private var keys: some View {
        HStack(spacing: 8) {
            Text(chords.isEmpty ? L10n.Keyboard.Editor.none : Keymap.label(chords))
                .font(chords.isEmpty ? .callout : .callout.monospaced())
                .foregroundStyle(.muted)
                .accessibilityIdentifier("keys.\(slot.id).label")
            Button { editor.record(slot, adding: false, preferences) } label: {
                Text(L10n.Keyboard.Editor.change).modifier(MinimumTouchTarget())
            }
            .accessibilityLabel(L10n.Keyboard.Editor.changeNamed(command: slot.action.title))
            .accessibilityIdentifier("keys.\(slot.id).change")
            Menu {
                if slot.takesSeveral, !chords.isEmpty {
                    Button(L10n.Keyboard.Editor.add) { editor.record(slot, adding: true, preferences) }
                }
                Button(L10n.Keyboard.Editor.clear) { editor.clear(slot, preferences) }
                    .disabled(chords.isEmpty)
                Button(L10n.Keyboard.Editor.reset(keys: slot.defaults.isEmpty
                        ? L10n.Keyboard.Editor.none : Keymap.label(slot.defaults))) {
                    editor.reset(slot, preferences)
                }
                .disabled(chords == slot.defaults)
            } label: {
                Label(L10n.Keyboard.Editor.more(command: slot.action.title), systemImage: "ellipsis.circle")
                    .labelStyle(.iconOnly)
                    .modifier(MinimumTouchTarget())
            }
            .menuIndicator(.hidden)
            .fixedSize()
            .accessibilityIdentifier("keys.\(slot.id).more")
        }
        // Each control its own target: a row of plain buttons in a list is
        // one, and a tap anywhere would press them all.
        .buttonStyle(.borderless)
    }
}
