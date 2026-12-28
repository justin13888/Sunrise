import SwiftUI

/// `?`: what the keyboard can do from here.
///
/// It carries the vim-mode switch as well as the list. The spec makes vim mode
/// a Settings toggle and Settings has one, bound to this same
/// `KeyboardPreferences` — one setting, two doors. This is the second door
/// because the sheet that answers "what are the keys" is where somebody asking
/// that question already is, and
/// `docs/10-cross-cutting/accessibility.md` requires the setting to be
/// reachable rather than merely to exist.
struct CheatSheetView: View {
    @Bindable var preferences: KeyboardPreferences
    let screen: KeyScreen
    let dismiss: () -> Void

    private var context: KeyboardContext {
        KeyboardContext(screen: screen, keymap: preferences.keymap, vimMode: preferences.vimMode)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(L10n.Keyboard.cheatSheetTitle).font(.title3.weight(.semibold))
                Spacer()
                Button(L10n.Action.done, action: dismiss)
                    .keyboardShortcut(.cancelAction)
            }
            .padding(16)
            Divider()
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    ForEach(CheatSheet.sections(for: context)) { section in
                        VStack(alignment: .leading, spacing: 6) {
                            Text(section.title)
                                .font(.caption.weight(.semibold))
                                .foregroundStyle(.muted)
                            ForEach(section.rows) { row in
                                TrailingRow(alignment: .firstTextBaseline) {
                                    Text(row.title)
                                } trailing: {
                                    Text(row.keys)
                                        .font(.callout.monospaced())
                                        .foregroundStyle(.muted)
                                }
                                .accessibilityElement(children: .combine)
                            }
                        }
                    }
                }
                .padding(16)
            }
            Divider()
            VStack(alignment: .leading, spacing: 4) {
                Toggle(L10n.Keyboard.vimToggle, isOn: $preferences.vimMode)
                    .accessibilityIdentifier("cheatsheet.vim")
                Text(L10n.Keyboard.vimNote(device: Platform.deviceName))
                    .font(.caption)
                    .foregroundStyle(.muted)
            }
            .padding(16)
        }
        .macSheetFrame(width: 460, height: 560)
        .plainSheetBackground()
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("cheatsheet")
    }
}
