import SwiftUI

/// The menu bar's daily snapshot.
struct MenuBarView: View {
    let model: MenuBarModel
    let openMain: () -> Void
    let openCapture: () -> Void
    let hotkey: HotkeyStatus
    var keymap = Keymap.standard

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if model.snapshot.isEmpty {
                Text(L10n.Menu.nothingOutstanding)
                    .font(.callout)
            } else {
                counts
            }

            Divider()

            HStack(spacing: 6) {
                Image(systemName: model.sync.symbol)
                    .foregroundStyle(
                        model.sync.tone == .alert ? AnyShapeStyle(.orange) : AnyShapeStyle(.muted)
                    )
                Text(model.sync.label)
                    .font(.caption)
                    .foregroundStyle(.muted)
            }
            if let detail = model.sync.detail {
                Text(detail).font(.caption2).foregroundStyle(.muted)
            }
            if let error = model.errorMessage {
                Text(error).font(.caption2).foregroundStyle(.orange)
            }

            Divider()

            Button(L10n.Menu.quickCapture, action: openCapture)
                .keyboardShortcut(for: .quickCaptureGlobal, in: keymap)
            if hotkey.needsAttention {
                Text(hotkey.explanation(keymap)).font(.caption2).foregroundStyle(.muted)
            }
            Button(L10n.Menu.openApp, action: openMain)
            Button(L10n.Menu.quitApp) { NSApplication.shared.terminate(nil) }
                .keyboardShortcut(Keymap.fixed(.quit))
        }
        .padding(12)
        .frame(width: 260)
        .accessibilityIdentifier("menu-bar-snapshot")
        .onAppear { model.isVisible = true }
        .onDisappear { model.isVisible = false }
    }

    private var counts: some View {
        VStack(alignment: .leading, spacing: 3) {
            row(L10n.Menu.late, model.snapshot.late, emphasised: model.snapshot.late > 0)
            row(L10n.Menu.dueToday, model.snapshot.dueToday)
            row(L10n.Menu.planned, model.snapshot.planned)
            row(L10n.Menu.carriedOver, model.snapshot.carriedOver)
            row(L10n.Menu.inbox, model.snapshot.inbox)
            if model.snapshot.doneToday > 0 {
                row(L10n.Menu.doneToday, model.snapshot.doneToday)
            }
        }
    }

    @ViewBuilder
    private func row(_ label: String, _ tally: Int, emphasised: Bool = false) -> some View {
        if tally > 0 {
            HStack {
                Text(label).font(.callout)
                Spacer()
                Text("\(tally)")
                    .font(.callout.monospacedDigit().weight(emphasised ? .bold : .regular))
                    .foregroundStyle(emphasised ? .orange : .primary)
            }
        }
    }
}
