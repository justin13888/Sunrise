import SwiftUI

/// The choice between several replacements of the account identity (ADR-0089), above the
/// device list. Nothing is here where there is nothing to choose.
struct IdentitySidesSection: View {
    @Bindable var model: IdentitySidesModel
    /// Leads to a new recovery code, after a choice that ended the old one. `nil` where
    /// this device cannot make one.
    let newCode: (() -> Void)?
    /// What else hangs on the identity is read again after a choice.
    let chosen: () async -> Void

    @State private var choosing: IdentitySideRow?

    var body: some View {
        if !model.rows.isEmpty || model.lastChoice != nil {
            Section(L10n.IdentitySides.title) {
                if !model.rows.isEmpty {
                    Text(L10n.IdentitySides.note(device: Platform.deviceName))
                        .font(.caption)
                        .foregroundStyle(.muted)
                        .accessibilityIdentifier("identitySides.note")
                }
                ForEach(model.rows, id: \.identityRef) { side in
                    sideRow(side)
                }
                report
                if let error = model.errorMessage {
                    Label(error, systemImage: "exclamationmark.triangle")
                        .font(.caption)
                        .foregroundStyle(.muted)
                }
            }
            .confirmationDialog(
                L10n.IdentitySides.confirmTitle(name: choosing.map(IdentitySidesModel.name) ?? ""),
                isPresented: Binding(get: { choosing != nil }, set: { if !$0 { choosing = nil } }),
                titleVisibility: .visible,
                presenting: choosing
            ) { side in
                Button(
                    L10n.IdentitySides.confirm(name: IdentitySidesModel.name(of: side)),
                    role: side.makerRemoved ? .destructive : nil
                ) {
                    choose(side)
                }
                .accessibilityIdentifier("identitySides.confirm")
                Button(L10n.IdentitySides.stay, role: .cancel) {}
            } message: { side in
                Text(IdentitySidesModel.confirmation(of: side, made: made(side), device: Platform.deviceName))
            }
        }
    }

    private func sideRow(_ side: IdentitySideRow) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(L10n.IdentitySides.madeBy(name: IdentitySidesModel.name(of: side), date: made(side)))
            ForEach(IdentitySidesModel.lines(of: side, device: Platform.deviceName), id: \.self) { line in
                Text(line)
                    .font(.caption)
                    .foregroundStyle(.muted)
            }
            action(side)
        }
        .accessibilityIdentifier("identitySides.row")
    }

    /// Where the maker was removed the button is behind one more step, so that the way
    /// back to a removed device is never the easy one.
    @ViewBuilder
    private func action(_ side: IdentitySideRow) -> some View {
        if side.followed {
            Button(L10n.IdentitySides.keep) { choose(side) }
                .accessibilityIdentifier("identitySides.keep")
        } else if side.makerRemoved {
            DisclosureGroup(L10n.IdentitySides.followRemoved) {
                Button(L10n.IdentitySides.followAnyway, role: .destructive) { choosing = side }
                    .accessibilityIdentifier("identitySides.followAnyway")
            }
            .font(.caption)
        } else {
            Button(L10n.IdentitySides.follow) { choosing = side }
                .accessibilityIdentifier("identitySides.follow")
        }
    }

    @ViewBuilder
    private var report: some View {
        if let done = model.lastChoice {
            VStack(alignment: .leading, spacing: 4) {
                ForEach(done.lines, id: \.self) { line in
                    Text(line)
                }
                if done.codeRetired, let newCode {
                    Button(L10n.Devices.newCodeNow, action: newCode)
                }
                Button(L10n.Devices.done) { model.dismissChoice() }
            }
            .font(.caption)
            .accessibilityIdentifier("identitySides.report")
        }
    }

    private func choose(_ side: IdentitySideRow) {
        Task {
            await model.choose(side)
            await chosen()
        }
    }

    private func made(_ side: IdentitySideRow) -> String {
        Date(timeIntervalSince1970: Double(side.madeAtMs) / 1000)
            .formatted(date: .abbreviated, time: .shortened)
    }
}
