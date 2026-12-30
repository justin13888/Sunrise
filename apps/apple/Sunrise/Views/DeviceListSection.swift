import SwiftUI

/// The device list, and the three security signals that belong on it.
///
/// A `Section` rather than a screen of its own, because it goes in the Settings
/// form both shells already present — `VaultWindow`'s sheet on the Mac,
/// `VaultTabs`'s on the phone — so one file reaches both clients. It sits
/// directly above the Vaults section, which is where "Add a device…" lives:
/// the surface that adds devices and the surface that lists them are the same
/// question asked twice.
///
/// Nothing here is phrased as an accusation, and `DeviceListModel` explains why
/// for each of the three marks a row can carry. A device list that cries wolf
/// about an ordinary pairing is a device list a user learns to close.
///
/// Every word on it is `L10n.Devices`, compiled from `i18n/en.toml`'s
/// `[apple.devices]` table: the first view read from the string catalog.
struct DeviceListSection: View {
    @Bindable var model: DeviceListModel
    /// Starts the ceremony for a new recovery code. `nil` where no session is behind
    /// the list, which leaves the button out.
    var newCode: (() -> RecoveryCodeModel)?

    @State private var ceremony: RecoveryCodeModel?
    @State private var confirmingNewCode = false
    @State private var revoking: DeviceListModel.Removal?
    @State private var withdrawing: DeviceListModel.DeviceRow?
    /// The name field's text, seeded from the certificate and committed on
    /// Return or when the field loses focus.
    @State private var nameDraft = ""
    @FocusState private var nameFocused: Bool

    var body: some View {
        IdentitySidesSection(
            model: model.sides,
            newCode: model.holdsIdentityKey ? newCode.map { make in { ceremony = make() } } : nil,
            chosen: { await model.refresh() }
        )
        Section(L10n.Devices.title) {
            thisDeviceName
            ForEach(model.rows) { row in
                deviceRow(row)
            }
            if model.rows.isEmpty {
                Text(L10n.Devices.empty)
                    .font(.caption)
                    .foregroundStyle(.muted)
            }
            identityKeyDisclosure
            revocationDisclosure
            withdrawalReport
            if let error = model.errorMessage {
                Label(error, systemImage: "exclamationmark.triangle")
                    .font(.caption)
                    .foregroundStyle(.muted)
                    .accessibilityIdentifier("devices.error")
            }
        }
        .task { await model.refresh() }
        .task { await model.follow() }
        .confirmationDialog(
            Self.removeConfirmTitle(nickname: revoking?.row.nickname),
            isPresented: Binding(get: { revoking != nil }, set: { if !$0 { revoking = nil } }),
            titleVisibility: .visible
        ) {
            // The four reasons the core takes, offered rather than defaulted.
            // `Command::RevokeDevice` records which one, and "stolen" and
            // "retired" are the same operation with very different meanings to
            // whoever reads the register later.
            ForEach(RevokeReasonChoice.allCases) { choice in
                Button(choice.title) {
                    if let row = revoking?.row { Task { await model.revoke(row, reason: choice.reason) } }
                    revoking = nil
                }
            }
            Button(L10n.Devices.cancel, role: .cancel) { revoking = nil }
        } message: {
            Text(Self.removeConfirmMessage(revoking, device: Platform.deviceName))
        }
        .confirmationDialog(
            L10n.Devices.newCodeConfirmTitle,
            isPresented: $confirmingNewCode,
            titleVisibility: .visible
        ) {
            Button(L10n.Devices.newCodeConfirm) { ceremony = newCode?() }
                .accessibilityIdentifier("devices.newCodeConfirm")
            Button(L10n.Devices.cancel, role: .cancel) {}
        } message: {
            Text(L10n.Devices.newCodeConfirmMessage)
        }
        .sheet(item: $ceremony) { code in
            RecoveryCodeView(model: code) { ceremony = nil }
        }
        // ADR-0056 §6: the three things a withdrawal does that a user would
        // not guess, stated before the button rather than after it.
        .confirmationDialog(
            Self.withdrawConfirmTitle(nickname: withdrawing?.nickname),
            isPresented: Binding(get: { withdrawing != nil }, set: { if !$0 { withdrawing = nil } }),
            titleVisibility: .visible
        ) {
            Button(L10n.Devices.withdrawConfirm) {
                if let row = withdrawing { Task { await model.withdraw(row) } }
                withdrawing = nil
            }
            .accessibilityIdentifier("devices.withdrawConfirm")
            Button(L10n.Devices.cancel, role: .cancel) { withdrawing = nil }
        } message: {
            Text(Self.withdrawConfirmMessage(device: Platform.deviceName))
        }
    }

    /// The confirmation dialog's title. A nickname is a non-optional `String`,
    /// so "no nickname" is the empty one, not only the absent row: both get the
    /// unnamed title rather than "Remove ?".
    nonisolated static func removeConfirmTitle(nickname: String?) -> String {
        guard let nickname, !nickname.isEmpty else { return L10n.Devices.removeConfirmTitleUnnamed }
        return L10n.Devices.removeConfirmTitle(name: nickname)
    }

    /// The removal's confirmation. What the person has to do something about comes first:
    /// the recovery code ends with it, or it has to be finished on another device
    /// (ADR-0089 §6). Then that it is better done online, where this device is not.
    nonisolated static func removeConfirmMessage(
        _ removal: DeviceListModel.Removal?,
        device: String
    ) -> String {
        var parts: [String] = []
        if removal?.row.removalRetiresCode == true { parts.append(L10n.Devices.removeRetiresCode) }
        if removal?.row.removalLeavesIdentity == true {
            parts.append(L10n.Devices.removeUnfinished(device: device))
        }
        parts.append(L10n.Devices.removeConfirmMessage)
        if removal?.caughtUp == false { parts.append(L10n.Devices.removeOffline) }
        return parts.joined(separator: "\n\n")
    }

    /// Whether a row can be removed: one that is not, or whose removal this device can
    /// finish.
    nonisolated static func canRemove(_ row: DeviceListModel.DeviceRow) -> Bool {
        !row.isThisDevice && (!row.revoked || row.removalUnfinished)
    }

    private func askToRemove(_ row: DeviceListModel.DeviceRow) {
        Task { revoking = await model.prepareRemoval(row) }
    }

    /// The withdrawal confirmation's title, unnamed on the same terms as
    /// ``removeConfirmTitle(nickname:)``.
    nonisolated static func withdrawConfirmTitle(nickname: String?) -> String {
        guard let nickname, !nickname.isEmpty else { return L10n.Devices.withdrawConfirmTitleUnnamed }
        return L10n.Devices.withdrawConfirmTitle(name: nickname)
    }

    /// ADR-0056 §6's three warnings, in its order: the keys the device is sent,
    /// the other devices whose removals still stand, and the relay, which
    /// refuses a device it was told of until the next sync asks it to let
    /// the device back in, and refuses that request where it recorded
    /// another remover (ADR-0056 §5).
    nonisolated static func withdrawConfirmMessage(device: String) -> String {
        [
            L10n.Devices.withdrawConfirmKeys(device: device),
            L10n.Devices.withdrawConfirmOthers,
            L10n.Devices.withdrawConfirmRelay
        ].joined(separator: "\n\n")
    }

    @ViewBuilder
    private func deviceRow(_ row: DeviceListModel.DeviceRow) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack {
                Text(row.nickname.isEmpty ? L10n.Devices.unnamed : row.nickname)
                Spacer()
                Text(row.platform)
                    .font(.caption)
                    .foregroundStyle(.muted)
            }
            Text(row.shownID)
                .font(.caption2)
                .monospaced()
                .foregroundStyle(.muted)
            ForEach(marks(row), id: \.self) { mark in
                Text(mark)
                    .font(.caption)
                    .foregroundStyle(.muted)
            }
        }
        .accessibilityIdentifier("devices.row")
        .swipeActions(edge: .trailing) {
            if Self.canRemove(row) {
                Button(L10n.Devices.remove, role: .destructive) { askToRemove(row) }
                    .accessibilityIdentifier("devices.revoke")
            }
            // Only where the core says this device may withdraw: a removal
            // another device made, or one signed as the account identity, is
            // not this device's to take back (ADR-0056 §6).
            if row.withdrawable {
                Button(L10n.Devices.withdraw) { withdrawing = row }
                    .accessibilityIdentifier("devices.withdraw")
            }
        }
        .contextMenu {
            if Self.canRemove(row) {
                Button(L10n.Devices.removeEllipsis, role: .destructive) { askToRemove(row) }
            }
            if row.withdrawable {
                Button(L10n.Devices.withdrawEllipsis) { withdrawing = row }
            }
        }
    }

    /// This device's name, editable where the device can re-issue its own
    /// certificate (#1383).
    ///
    /// Disabled with the reason on a device added by pairing: its certificate
    /// was signed by the device that paired it, which is the only one that can
    /// sign another. Committed when focus leaves the field, which Return also
    /// does, so there is no Save button to miss; a blank field puts the name
    /// back. Focus loss is the one trigger: on iOS Return ends focus as well,
    /// and committing from both would re-issue the certificate twice.
    @ViewBuilder
    private var thisDeviceName: some View {
        LabeledContent(L10n.Devices.nameLabel) {
            TextField(L10n.Devices.nameLabel, text: $nameDraft)
                .labelsHidden()
                .multilineTextAlignment(.trailing)
                .focused($nameFocused)
                .onSubmit { nameFocused = false }
                .disabled(!model.canRenameThisDevice)
                .accessibilityIdentifier("devices.thisDeviceName")
        }
        .onChange(of: model.thisDeviceName, initial: true) { _, name in
            if !nameFocused { nameDraft = name }
        }
        .onChange(of: nameFocused) { _, focused in
            if !focused { commitName() }
        }
        if !model.canRenameThisDevice, !model.thisDeviceName.isEmpty {
            SettingsCaption(hint: L10n.Devices.renameUnavailable(device: Platform.deviceName))
        }
        if let error = model.renameError {
            SettingsCaption(refusal: error)
                .accessibilityIdentifier("devices.renameError")
        }
    }

    private func commitName() {
        let draft = nameDraft
        Task {
            await model.renameThisDevice(to: draft)
            nameDraft = model.thisDeviceName
        }
    }

    /// The marks a row carries, in the order they matter.
    ///
    /// Prose rather than badges, because each one needs its consequence said in
    /// the same breath. `current` and `admittedAfterRevocation` are both states
    /// an honest device reaches, and a red dot cannot say so.
    private func marks(_ row: DeviceListModel.DeviceRow) -> [String] {
        var out: [String] = []
        if row.isThisDevice { out.append(L10n.Devices.markThisDevice(device: Platform.deviceName)) }
        // ADR-0058 §7: a removal only the identity-holding device can take
        // back, beside one a later change can. Both say "removed"; the signed
        // one says who can take it back, and the ordinary one says what
        // taking it back would leave.
        if row.revoked {
            out.append(
                row.revokedByAuthority ? L10n.Devices.markRemovedByAuthority : L10n.Devices.markRemoved
            )
        }
        if row.revoked, row.removalUnfinished { out.append(L10n.Devices.markUnfinished) }
        if !row.revoked, row.readBounded {
            // The two removal facts have come apart. Since ADR-0041 the
            // register is a fold, so a removal stops being recorded once the
            // ledger shows its own author was removed first, while the key
            // bound never comes back. Without this line the row looks like any
            // other member while receiving nothing at all — the one outcome of
            // that design a user could be surprised by. Worded as a state with
            // its remedy, for the same reason the two marks below are.
            out.append(L10n.Devices.markReadBounded)
        }
        // ADR-0056 §5: a reinstatement still queued, or one the relay
        // refused, which is the only state that sends the user to pair again.
        if let relay = row.relayMark(device: Platform.deviceName) { out.append(relay) }
        if !row.current {
            out.append(L10n.Devices.markNotCurrent)
        }
        if row.admittedAfterRevocation {
            out.append(L10n.Devices.markAdmittedAfterRevocation)
        }
        return out
    }

    /// #144's first signal. Shown only where it is true — a device that does
    /// not hold the key has nothing to be careful about, and a warning printed
    /// on every account is a warning nobody reads.
    @ViewBuilder
    private var identityKeyDisclosure: some View {
        if model.holdsIdentityKey {
            Text(L10n.Devices.identityKey(device: Platform.deviceName))
            .font(.caption)
            .foregroundStyle(.muted)
            .accessibilityIdentifier("devices.identityKey")
            if newCode != nil {
                Button(L10n.Devices.newCodeEllipsis) { confirmingNewCode = true }
                    .accessibilityIdentifier("devices.newCode")
            }
        }
    }

    /// #144's third signal, and #160's disclosure beside it: what the last
    /// revocation did **not** achieve.
    ///
    /// The gated case replaces the whole report rather than appending to it.
    /// Nothing was removed, so "Removed X" is the one sentence that must not
    /// appear, and the rotation and relay lines below would all be answers to
    /// a question the user no longer has.
    ///
    /// Neither branch can contradict the relay queue. The gated branch says in
    /// fixed copy that the removal tells the relay nothing, and that is exact:
    /// a gated removal leaves its target current, and the core owes the relay
    /// an intent only while the register calls its device revoked — so an
    /// older intent for the same device, queued before its removal unwound, is
    /// held rather than sent (#257). The other branch reads
    /// `Core::relay_revocation_pending`, which answers from that same set.
    @ViewBuilder
    private var revocationDisclosure: some View {
        if let done = model.lastRevocation, done.gated {
            VStack(alignment: .leading, spacing: 4) {
                Text(L10n.Devices.gatedTitle(name: done.nickname))
                Text(L10n.Devices.gatedReason(device: Platform.deviceName, name: done.nickname))
                Text(L10n.Devices.gatedRemedy)
                unwoundNotice(done)
                Button(L10n.Devices.done) { model.dismissRevocation() }
            }
            .font(.caption)
            .accessibilityIdentifier("devices.revocationGated")
        } else if let done = model.lastRevocation {
            VStack(alignment: .leading, spacing: 4) {
                Text(L10n.Devices.removedTitle(name: done.nickname))
                if done.unrotatedStreams.isEmpty {
                    Text(L10n.Devices.removedAllRotated)
                } else {
                    Text(L10n.Devices.removedSomeUnrotated(count: done.unrotatedStreams.count))
                    ForEach(done.unrotatedStreams, id: \.self) { id in
                        Text(id).monospaced()
                    }
                }
                if done.codeRetired {
                    Text(L10n.Devices.removedCodeRetired)
                        .foregroundStyle(.orange)
                        .accessibilityIdentifier("devices.codeRetired")
                    if newCode != nil {
                        Button(L10n.Devices.newCodeNow) { ceremony = newCode?() }
                            .accessibilityIdentifier("devices.newCodeNow")
                    }
                }
                if done.unfinished {
                    Text(L10n.Devices.removedUnfinished(name: done.nickname))
                        .foregroundStyle(.orange)
                        .accessibilityIdentifier("devices.removalUnfinished")
                }
                Text(L10n.Common.IdentityNotice.checkDevices)
                authorityNotice(done)
                Text(done.relayPending ? L10n.Devices.relayPending : L10n.Devices.relayTold)
                unwoundNotice(done)
                Button(L10n.Devices.done) { model.dismissRevocation() }
            }
            .font(.caption)
            .accessibilityIdentifier("devices.revocationResult")
        }
    }

    /// What the last withdrawal did, in the model's words: only a reinstated
    /// device is called back, and the relay's half is said either way.
    @ViewBuilder
    private var withdrawalReport: some View {
        if let done = model.lastWithdrawal {
            VStack(alignment: .leading, spacing: 4) {
                ForEach(done.lines(device: Platform.deviceName), id: \.self) { line in
                    Text(line)
                }
                Button(L10n.Devices.done) { model.dismissWithdrawal() }
            }
            .font(.caption)
            .accessibilityIdentifier("devices.withdrawalResult")
        }
    }

    /// Which kind of removal went through (ADR-0058 §7).
    ///
    /// On the effective branch only: a signed removal is never gated, so a
    /// gated one is ordinary, and the gated report already says nothing was
    /// removed. When only out-of-date builds kept it ordinary, those devices
    /// are listed, because updating them is the remedy.
    @ViewBuilder
    private func authorityNotice(_ done: DeviceListModel.Revocation) -> some View {
        switch done.authority {
        case .signed:
            Text(L10n.Devices.authoritySigned)
                .accessibilityIdentifier("devices.authoritySigned")
        case .ordinary:
            Text(L10n.Devices.authorityOrdinary(device: Platform.deviceName))
                .accessibilityIdentifier("devices.authorityOrdinary")
        case let .awaitsUpdate(ids):
            Text(L10n.Devices.authorityAwaitsUpdate(count: ids.count))
                .accessibilityIdentifier("devices.authorityAwaitsUpdate")
            ForEach(ids, id: \.self) { id in
                Text(id).monospaced()
            }
        }
    }

    /// What this removal did to the account's record of **other** removals.
    ///
    /// Shown on both branches, because it is not about the device the user
    /// acted on. Applying any removal re-folds the whole register, and that can
    /// discard an older removal whose own author the ledger removes — the
    /// device then goes back to reading as an ordinary member on the list above
    /// while still receiving nothing. Silent when the set is empty, which is
    /// almost always.
    @ViewBuilder
    private func unwoundNotice(_ done: DeviceListModel.Revocation) -> some View {
        if !done.unwound.isEmpty {
            Text(L10n.Devices.unwound(count: done.unwound.count))
            ForEach(done.unwound, id: \.self) { id in
                Text(id).monospaced()
            }
        }
    }
}

/// The four reasons, with the words a user would use.
///
/// A local enum rather than rendering `DeviceRevokeReason` directly: the seam's
/// case names are the register's vocabulary, and "retired" on a button is less
/// clear than "No longer using it".
private enum RevokeReasonChoice: String, CaseIterable, Identifiable {
    case lost, stolen, retired, compromised

    var id: String { rawValue }

    var title: String {
        switch self {
        case .lost: L10n.Devices.reasonLost
        case .stolen: L10n.Devices.reasonStolen
        case .retired: L10n.Devices.reasonRetired
        case .compromised: L10n.Devices.reasonCompromised
        }
    }

    var reason: DeviceRevokeReason {
        switch self {
        case .lost: .lost
        case .stolen: .stolen
        case .retired: .retired
        case .compromised: .compromised
        }
    }
}

extension DeviceListModel.DeviceRow {
    /// The row's mark for ``relay``: queued for the next sync, or refused,
    /// which names the remedy. `nil` when there is nothing to ask.
    func relayMark(device: String) -> String? {
        switch relay {
        case .pending: L10n.Devices.markRelayQueued(device: device)
        case .refused: L10n.Devices.markRelayRefused(device: device)
        case .clear: nil
        }
    }
}
