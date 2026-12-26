import SwiftUI

/// What Settings → Data needs: the vault's snapshots, and how this shell opens
/// one read-only. The Mac opens a window of its own (`SnapshotWindowRequest`)
/// and passes no `open`; iOS presents a sheet, so it passes one.
struct SnapshotSettings {
    let model: SnapshotsModel
    var open: ((VaultSnapshotItem) -> Void)?
}

extension AccountView {
    /// Settings → Storage and Settings → Data, each when its model is there.
    @ViewBuilder var dataSections: some View {
        if let storage {
            StorageSection(model: storage)
        }
        if let snapshots {
            DataSection(model: snapshots.model, open: snapshots.open)
        }
        if let session {
            SetAsideSection(session: session)
        }
    }
}

/// Settings → Data: when the vault was last snapshotted, **Snapshot now**,
/// and each snapshot with **Verify** and **Open read-only…**
/// (`docs/04-storage/snapshots.md`).
struct DataSection: View {
    let model: SnapshotsModel
    /// Opens a snapshot read-only; on the Mac `nil` means a window of its own.
    var open: ((VaultSnapshotItem) -> Void)?
    #if os(macOS)
    @Environment(\.openWindow) private var openWindow
    #endif
    @State private var showsSnapshots = false

    var body: some View {
        Section(L10n.Snapshots.title) {
            LabeledContent(L10n.Snapshots.last) {
                Text(model.lastSnapshot?.formatted(date: .abbreviated, time: .shortened)
                    ?? L10n.Snapshots.never)
                    .foregroundStyle(.muted)
            }
            .accessibilityIdentifier("last-snapshot")
            Button(model.taking ? L10n.Snapshots.taking : L10n.Snapshots.snapshotNow) {
                Task { await model.snapshotNow() }
            }
            .disabled(model.taking)
            .accessibilityIdentifier("snapshot-now")
            if let error = model.errorMessage {
                Text(error).font(.caption).foregroundStyle(.red)
            }
            SettingsCaption(hint: L10n.Snapshots.hint)
            // Folded away, so Settings keeps its height while the list loads
            // and however many snapshots retention keeps.
            FoldingGroup(
                title: L10n.Snapshots.list(count: String(model.snapshots.count)),
                isExpanded: $showsSnapshots
            ) {
                ForEach(model.snapshots, id: \.id) { item in
                    row(item)
                }
            }
            .accessibilityIdentifier("snapshot-list")
        }
        .task { await model.refresh() }
    }

    private func row(_ item: VaultSnapshotItem) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                VStack(alignment: .leading) {
                    Text(SnapshotsModel.date(item.createdAtMs)
                        .formatted(date: .abbreviated, time: .shortened))
                    Text(SnapshotsModel.detail(item)).font(.caption).foregroundStyle(.muted)
                }
                Spacer()
                Button(L10n.Snapshots.verify) { Task { await model.verify(item.id) } }
                    .disabled(model.verdicts[item.id] == .checking)
                Button(L10n.Snapshots.open) { openReadOnly(item) }
            }
            if let verdict = model.verdicts[item.id] {
                verdictLine(verdict)
            }
        }
    }

    private func openReadOnly(_ item: VaultSnapshotItem) {
        if let open { return open(item) }
        #if os(macOS)
        openWindow(value: SnapshotWindowRequest(item))
        #endif
    }

    @ViewBuilder private func verdictLine(_ verdict: SnapshotsModel.Verdict) -> some View {
        switch verdict {
        case .checking:
            Text(L10n.Snapshots.verifying).font(.caption).foregroundStyle(.muted)
        case .sound:
            Label(L10n.Snapshots.sound, systemImage: "checkmark.seal")
                .font(.caption).foregroundStyle(.green)
        case let .damaged(problems):
            Label(L10n.Snapshots.damaged(problems: problems.joined(separator: "; ")),
                  systemImage: "exclamationmark.triangle")
                .font(.caption).foregroundStyle(.red)
        case let .failed(message):
            Text(message).font(.caption).foregroundStyle(.red)
        }
    }
}
