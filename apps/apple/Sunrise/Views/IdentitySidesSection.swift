import SwiftUI

/// The choice between several replacements of the account identity (ADR-0089), above the
/// device list, asked as which device is the person's. Nothing is here where there is only
/// one. After the choice a button leads back to it.
struct IdentitySidesSection: View {
    @Bindable var model: IdentitySidesModel
    /// Leads to a new recovery code, after a choice that ended the old one. `nil` where
    /// this device cannot make one.
    let newCode: (() -> Void)?
    /// What else hangs on the identity is read again after a choice.
    let chosen: () async -> Void

    @State private var question: IdentitySidesModel.Question?
    /// Those there is a reason to doubt that the person says they know.
    @State private var known: Set<EntityRef> = []
    /// Whether the person asked for the sides they have chosen between.
    @State private var reviewing = false

    private typealias Words = L10n.IdentitySides

    var body: some View {
        if !model.rows.isEmpty || model.lastChoice != nil {
            Section(Words.title) {
                report
                if model.isOpen || reviewing {
                    sides
                } else if !model.rows.isEmpty {
                    caption(Words.settled)
                    Button(Words.showAll) { reviewing = true }
                        .font(.caption)
                        .accessibilityIdentifier("identitySides.showAll")
                }
                if let error = model.errorMessage {
                    Label(error, systemImage: "exclamationmark.triangle")
                        .font(.caption)
                        .foregroundStyle(.muted)
                }
            }
            .confirmationDialog(
                Words.confirmTitle(name: question.map { IdentitySidesModel.name(of: $0.side) } ?? ""),
                isPresented: Binding(get: { question != nil }, set: { if !$0 { question = nil } }),
                titleVisibility: .visible,
                presenting: question
            ) { asked in
                let name = IdentitySidesModel.name(of: asked.side)
                Button(
                    asked.side.followed ? Words.confirmKeep(name: name) : Words.confirm(name: name),
                    role: asked.side.needsCare ? .destructive : nil
                ) {
                    choose(asked)
                }
                .accessibilityIdentifier("identitySides.confirm")
                Button(Words.stay, role: .cancel) {}
            } message: { asked in
                Text(IdentitySidesModel.confirmation(
                    of: asked, made: made(asked.side), device: Platform.deviceName
                ))
            }
        }
    }

    @ViewBuilder
    private var sides: some View {
        caption(Words.note(device: Platform.deviceName))
            .accessibilityIdentifier("identitySides.note")
        ForEach(model.rows, id: \.identityRef) { side in
            sideRow(side)
        }
        if model.more > 0 {
            caption(Words.more(count: model.more, device: Platform.deviceName))
                .accessibilityIdentifier("identitySides.more")
        }
    }

    private func caption(_ words: String) -> some View {
        Text(words)
            .font(.caption)
            .foregroundStyle(.muted)
    }

    private func sideRow(_ side: IdentitySideRow) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            if let name = side.makerName, !name.isEmpty { Text(name) }
            Text(side.makerShortId)
                .font(.caption2)
                .monospaced()
                .foregroundStyle(.muted)
            caption(Words.date(date: made(side)))
            ForEach(IdentitySidesModel.lines(of: side, device: Platform.deviceName), id: \.self) { line in
                caption(line)
            }
            action(side)
        }
    }

    /// Where there is a reason to doubt the device the button is behind one more step, also
    /// to keep it, so that the way to a removed or a made-up one is never the easy one.
    @ViewBuilder
    private func action(_ side: IdentitySideRow) -> some View {
        let settled = side.followed && !model.isOpen
        if settled {
            EmptyView()
        } else if side.needsCare, !known.contains(side.identityRef) {
            Button(Words.doubted) { known.insert(side.identityRef) }
                .font(.caption)
                .accessibilityIdentifier("identitySides.doubted")
        } else if side.needsCare {
            Button(side.followed ? Words.keepAnyway : Words.followAnyway, role: .destructive) { ask(side) }
                .accessibilityIdentifier("identitySides.anyway")
        } else if side.followed {
            Button(Words.keep) { Task { choose(await model.question(of: side)) } }
                .accessibilityIdentifier("identitySides.keep")
        } else {
            Button(Words.follow) { ask(side) }
                .accessibilityIdentifier("identitySides.follow")
        }
    }

    private func ask(_ side: IdentitySideRow) {
        Task { question = await model.question(of: side) }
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

    private func choose(_ asked: IdentitySidesModel.Question) {
        Task {
            await model.choose(asked)
            known = []
            reviewing = false
            await chosen()
        }
    }

    private func made(_ side: IdentitySideRow) -> String {
        Date(timeIntervalSince1970: Double(side.madeAtMs) / 1000)
            .formatted(date: .abbreviated, time: .shortened)
    }
}
