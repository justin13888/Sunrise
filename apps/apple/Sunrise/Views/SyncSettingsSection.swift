import SwiftUI

/// Settings › Sync: where the relay is, and whether anything is missing or
/// forked. The conflicting changes of every task follow in a section of their
/// own.
///
/// Its own view rather than a section written out in ``AccountView``, whose file
/// is at the length limit, and so that the poll's lifetime is this section's.
struct SyncSettingsSection: View {
    @Bindable var settings: AppSettings
    /// The open vault, or `nil` where there is none to say anything about.
    let bridge: CoreBridge?

    @State private var status = SyncStatusModel()
    @State private var conflicts: TaskConflictsModel?

    var body: some View {
        Section(L10n.Account.sectionSync) {
            TextField(
                L10n.Account.relayUrl,
                text: $settings.relayURL,
                prompt: Text(verbatim: "http://127.0.0.1:8443")
            )
            .textInput(.url)
            .textContentType(.URL)
            SettingsCaption(hint: L10n.Account.relayHint(device: Platform.deviceName),
                            refusal: settings.relayURLRefusal)
            if let bridge {
                health
                    .task(id: ObjectIdentifier(bridge)) { await status.poll(from: bridge) }
                    .task(id: ObjectIdentifier(bridge)) {
                        let model = TaskConflictsModel(bridge: bridge, task: nil)
                        conflicts = model
                        await model.run()
                    }
            }
        }
        TaskConflictsSection(model: conflicts, isForAllTasks: true)
    }

    private var health: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(L10n.SyncHealth.title)
            ForEach(SyncHealthLine.lines(status.snapshot)) { line in
                Label {
                    Text(line.text).foregroundStyle(.muted)
                } icon: {
                    Image(systemName: line.symbol).foregroundStyle(colour(line.tone))
                }
                .font(.callout)
                .accessibilityElement(children: .combine)
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("settings.syncHealth")
    }

    private func colour(_ tone: SyncHealthLine.Tone) -> ThemedColor {
        switch tone {
        case .alert: .warning
        case .working: .accent
        case .fine: .success
        }
    }
}
