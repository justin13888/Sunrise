import SwiftUI

/// The choice between several replacements of the account identity (ADR-0089), above the
/// device list, asked as which device the person still has and trusts. Nothing is here where there is only
/// one. After the choice a button leads back to it.
struct IdentitySidesSection: View {
    @Bindable var model: IdentitySidesModel
    /// Leads to a new recovery code, after a choice that ended the old one. `nil` where
    /// this device cannot make one.
    let newCode: (() -> Void)?
    /// What else hangs on the identity is read again after a choice.
    let chosen: () async -> Void

    @State private var question: IdentitySidesModel.Question?
    /// Those of other devices that the person says they still have and trust.
    @State private var known: Set<EntityRef> = []
    /// Whether the person asked for the sides they have chosen between.
    @State private var reviewing = false

    private typealias Words = L10n.IdentitySides

    var body: some View {
        if !model.rows.isEmpty || model.lastChoice != nil || model.gone != nil {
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
                if let error = model.errorMessage ?? model.gone {
                    Label(error, systemImage: "exclamationmark.triangle")
                        .font(.caption)
                        .foregroundStyle(.muted)
                }
            }
            .confirmationDialog(
                question.map(title) ?? "",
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
                Text(IdentitySidesModel.confirmation(of: asked, device: Platform.deviceName))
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

    private func title(_ question: IdentitySidesModel.Question) -> String {
        let name = IdentitySidesModel.name(of: question.side)
        return question.side.followed ? Words.confirmKeepTitle(name: name) : Words.confirmTitle(name: name)
    }

    private func sideRow(_ side: IdentitySideRow) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            if let name = side.makerName, !name.isEmpty { Text(name) }
            Text(side.makerShortId)
                .font(.caption2)
                .monospaced()
                .foregroundStyle(.muted)
            caption(Words.date(date: IdentitySidesModel.date(side.madeAtMs)))
            ForEach(IdentitySidesModel.lines(of: side, device: Platform.deviceName), id: \.self) { line in
                caption(line)
            }
            if model.changed == side.identityRef {
                Label(changed(side), systemImage: "exclamationmark.triangle")
                .font(.caption)
                .accessibilityIdentifier("identitySides.changed")
            }
            action(side)
        }
    }

    /// The button is behind one more step on each that another device made, also to keep it.
    /// This device cannot tell which of them to believe, so none is the easy one.
    @ViewBuilder
    private func action(_ side: IdentitySideRow) -> some View {
        if side.followed, !model.isOpen {
            EmptyView()
        } else if side.needsCare, !known.contains(side.identityRef) {
            button(Words.have, side, "have") { known.insert(side.identityRef) }
                .font(.caption)
        } else if side.followed {
            button(Words.keep, side, "keep") { ask(side) }
        } else {
            button(Words.follow, side, "follow") { ask(side) }
        }
    }

    /// A screen reader says which device it is, since each side has the same buttons.
    private func button(
        _ title: String, _ side: IdentitySideRow, _ id: String, action: @escaping () -> Void
    ) -> some View {
        Button(title, action: action)
            .accessibilityLabel(Words.actionLabel(action: title, name: IdentitySidesModel.name(of: side)))
            .accessibilityIdentifier("identitySides.\(id)")
    }

    /// Why a side that was confirmed was not taken.
    private func changed(_ side: IdentitySideRow) -> String {
        Words.changed(device: Platform.deviceName, name: IdentitySidesModel.name(of: side))
    }

    private func ask(_ side: IdentitySideRow) {
        Task {
            question = await model.question(of: side)
            if let gone = model.gone { AccessibilityNotification.Announcement(gone).post() }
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

    private func choose(_ asked: IdentitySidesModel.Question) {
        Task {
            // The row says so then. No dialog is opened from here: this one can still be
            // closing, and the next would be dropped.
            guard await model.choose(asked) else {
                AccessibilityNotification.Announcement(changed(asked.side)).post()
                return
            }
            known = []
            reviewing = false
            await chosen()
        }
    }
}
