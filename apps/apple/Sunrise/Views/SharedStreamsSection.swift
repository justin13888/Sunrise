import SwiftUI

/// Settings → Shared with you: each Stream another account shared with this
/// one, its owner's identity id, how it reads, and Decline.
///
/// Its own view rather than another section on ``AccountView``, whose file
/// is at the length limit, and so that the model's lifetime is this
/// section's.
struct SharedStreamsSection: View {
    let bridge: CoreBridge
    /// Read at the moment Decline is confirmed, for the reason
    /// ``SessionModel/shareRelayTarget()`` gives.
    let relay: () -> ShareRelayTarget?
    @State private var model = SharedStreamsModel()
    @State private var confirming: SharedStream?

    var body: some View {
        Section(L10n.Sharing.section) {
            if let rows = model.rows {
                if rows.isEmpty {
                    Text(L10n.Sharing.none).foregroundStyle(.secondary)
                }
                // By the whole row: two owners can name the same Stream id.
                ForEach(rows, id: \.self) { row in
                    rowView(row)
                }
                Text(L10n.Sharing.caption).font(.caption).foregroundStyle(.secondary)
            }
            if let error = model.errorMessage {
                Text(error).font(.caption).foregroundStyle(.red)
            }
        }
        .accessibilityIdentifier("account.sharedStreams")
        // Keyed on the bridge, so switching vaults lists the new vault's.
        .task(id: ObjectIdentifier(bridge)) { await model.refresh(from: bridge) }
        .confirmationDialog(
            L10n.Sharing.declineTitle(name: confirming?.name ?? ""),
            isPresented: Binding(get: { confirming != nil }, set: { if !$0 { confirming = nil } }),
            presenting: confirming
        ) { row in
            Button(L10n.Sharing.decline, role: .destructive) {
                Task { await model.decline(row, from: bridge, at: relay()) }
            }
        } message: { _ in
            Text(L10n.Sharing.declineMessage)
        }
    }

    private func rowView(_ row: SharedStream) -> some View {
        HStack(alignment: .firstTextBaseline) {
            VStack(alignment: .leading, spacing: 2) {
                Text(row.name)
                Text(L10n.Sharing.rowFrom(identity: row.granterIdentityId))
                    .font(.caption)
                    .monospaced()
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
                Text(SharedStreamsModel.state(of: row, now: Date()))
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Spacer()
            if model.declining == row.stream {
                ProgressView().controlSize(.small)
            } else {
                Button(L10n.Sharing.decline, role: .destructive) { confirming = row }
                    .disabled(model.declining != nil)
            }
        }
    }
}
