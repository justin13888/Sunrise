import SwiftUI

/// The sync badge.
struct SyncStatusView: View {
    let presentation: SyncPresentation

    var body: some View {
        Label(presentation.label, systemImage: presentation.symbol)
            .foregroundStyle(colour)
            .help(presentation.detail ?? presentation.label)
            .accessibilityLabel(
                presentation.detail.map { L10n.Sync.accessibility(label: presentation.label, detail: $0) }
                    ?? presentation.label
            )
            .accessibilityIdentifier("sync-status")
    }

    /// The palette's colours rather than the system's: the badge is read as
    /// text, and the system green, orange and secondary grey are all under
    /// 4.5:1 on a light toolbar (#1353).
    private var colour: ThemedColor {
        switch presentation.tone {
        case .ok: .success
        case .working: .accent
        case .idle: .muted
        case .alert: .warning
        }
    }
}

/// The banner an incomplete vault gets, on top of the badge.
///
/// A badge alone is not enough for `Degraded`: the user has to be told that
/// edits exist which this Mac will not receive, and a tooltip is not telling
/// them.
struct SyncWarningBanner: View {
    let presentation: SyncPresentation

    var body: some View {
        if presentation.isKnownIncomplete {
            HStack(alignment: .top, spacing: 10) {
                Image(systemName: presentation.symbol)
                    .foregroundStyle(.orange)
                VStack(alignment: .leading, spacing: 2) {
                    Text(presentation.label).font(.headline)
                    if let detail = presentation.detail {
                        Text(detail).font(.callout).foregroundStyle(.secondary)
                    }
                }
                Spacer(minLength: 0)
            }
            .padding(12)
            .background(.orange.opacity(0.12), in: .rect(cornerRadius: 8))
            .padding(.horizontal, 12)
            .padding(.top, 8)
        }
    }
}

#Preview {
    VStack {
        SyncStatusView(presentation: .unknown)
        SyncWarningBanner(
            presentation: SyncPresentation(
                SyncSnapshot(state: .degraded, outboxPending: 0, peerDevices: 1, lastSyncMs: nil)
            )
        )
    }
    .padding()
}
