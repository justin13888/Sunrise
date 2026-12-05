import SwiftUI

/// The sheet a `sunrise://share/<token>` link opens: "Stream X shared with you
/// by Y. Accept?"
///
/// The granter's identity id is on screen, selectable and in full, before
/// Accept is: `docs/03-crypto/sharing-with-others.md` §Granting access step 5
/// has the person compare it with the owner over another channel, because
/// the link alone does not prove who sent it.
struct ShareAcceptView: View {
    @State private var model: ShareAcceptModel
    let done: () -> Void

    init(invite: ShareInvite, calls: ShareCalls, done: @escaping () -> Void) {
        _model = State(initialValue: ShareAcceptModel(invite: invite, calls: calls))
        self.done = done
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Label(L10n.Sharing.title, systemImage: "person.2")
                .font(.headline)
            content
            Spacer(minLength: 0)
            buttons
        }
        .padding(20)
        .macSheetFrame(width: 460)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("share.accept")
        .interactiveDismissDisabled(model.phase.isAccepting)
        .task { await model.open() }
    }

    @ViewBuilder
    private var content: some View {
        switch model.phase {
        case .opening:
            ProgressView(L10n.Sharing.opening)
        case let .offered(offer), let .accepting(offer):
            offerDetails(offer)
        case let .failed(offer, reason):
            offerDetails(offer)
            Text(reason)
                .foregroundStyle(.red)
                .accessibilityIdentifier("share.failure")
        case let .accepted(offer):
            Text(L10n.Sharing.accepted(name: offer.name))
                .accessibilityIdentifier("share.accepted")
        case let .refused(reason):
            Text(L10n.Sharing.refusedTitle).font(.title3)
            Text(reason).accessibilityIdentifier("share.refusal")
        }
    }

    private func offerDetails(_ offer: ShareOffer) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(L10n.Sharing.offered(name: offer.name)).font(.title3)
            VStack(alignment: .leading, spacing: 4) {
                Text(L10n.Sharing.fromLabel).font(.caption).foregroundStyle(.secondary)
                Text(verbatim: offer.granterIdentityId)
                    .monospaced()
                    .textSelection(.enabled)
                    .accessibilityIdentifier("share.granter")
            }
            Text(L10n.Sharing.checkHint).font(.callout).foregroundStyle(.secondary)
            if let ending = ShareAcceptModel.ending(offer) {
                Text(ending).font(.callout)
            }
        }
    }

    @ViewBuilder
    private var buttons: some View {
        HStack {
            Spacer()
            switch model.phase {
            case .offered, .failed, .accepting:
                // Not while the relay is being asked: the claim goes ahead
                // whether or not anyone is looking, and the sheet is where
                // its outcome is said.
                Button(L10n.Sharing.notNow, role: .cancel, action: done)
                    .keyboardShortcut(.cancelAction)
                    .disabled(model.phase.isAccepting)
                Button(acceptTitle) { Task { await model.accept() } }
                    .keyboardShortcut(.defaultAction)
                    .disabled(!model.phase.canAccept)
                    .accessibilityIdentifier("share.acceptButton")
            case .opening, .accepted, .refused:
                Button(L10n.Action.done, action: done)
                    .keyboardShortcut(.defaultAction)
            }
        }
    }

    private var acceptTitle: String {
        switch model.phase {
        case .accepting: L10n.Sharing.accepting
        case .failed: L10n.Action.tryAgain
        default: L10n.Sharing.accept
        }
    }
}
