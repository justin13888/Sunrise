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

/// The banners an incomplete vault gets, on top of the badge: one for changes
/// that will not arrive, one naming the streams an update of Sunrise brings,
/// and one for a relay too old to erase the files of what was deleted.
///
/// A badge alone is not enough for either: the user has to be told that edits
/// exist which this device does not have, and a tooltip is not telling them.
struct SyncWarningBanner: View {
    let presentation: SyncPresentation

    var body: some View {
        if presentation.isKnownIncomplete {
            banner(
                symbol: presentation.symbol,
                title: presentation.label,
                detail: presentation.detail
            )
        }
        if let update = presentation.updateDetail {
            banner(symbol: "arrow.down.circle", title: L10n.Sync.updateNeeded, detail: update)
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("sync-update-banner")
        }
        if presentation.relayKeepsFiles {
            banner(
                symbol: "externaldrive.badge.exclamationmark",
                title: L10n.Sync.relayKeepsFiles,
                detail: L10n.Sync.relayKeepsFilesDetail
            )
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("sync-relay-keeps-files-banner")
        }
    }

    private func banner(symbol: String, title: String, detail: String?) -> some View {
        HStack(alignment: .top, spacing: 10) {
            Image(systemName: symbol)
                .foregroundStyle(.orange)
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.headline)
                if let detail {
                    Text(detail).font(.callout).foregroundStyle(.muted)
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
