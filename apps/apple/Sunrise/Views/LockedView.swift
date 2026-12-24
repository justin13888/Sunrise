import SwiftUI

/// A vault that exists and cannot be opened.
///
/// Never creates a new vault over this one: that repair is the destructive
/// one, and this is the screen a user reaches in a panic. What it offers for a
/// vault whose key is gone is **Start fresh** (#1462), which sets the vault
/// aside, deletes nothing, asks first, and comes after every way of getting
/// the key back. It says which vault this is, so the choice can be made.
///
/// It does offer the repair it has been *naming* since it was written.
/// `LockReason.keyMissingForExistingVault` tells the user to "pair with a
/// device that still has it", and until this button existed the app had no way
/// to do that — which made the one instruction on the screen a dead end. That
/// is worse than saying nothing: it reads as though the user is missing
/// something.
struct LockedView: View {
    let reason: SessionModel.LockReason
    let retry: () async -> Void
    /// The session this screen is a phase of. Passed in by ``RootView``, which
    /// owns it; optional only so a preview can stand this screen up without
    /// one.
    let session: SessionModel?

    @State private var pairing: PairingModel?
    @State private var settings = AppSettings()
    /// Why starting fresh did not.
    @State private var startFreshError: String?

    var body: some View {
        VStack(spacing: 16) {
            Image(systemName: "lock.trianglebadge.exclamationmark")
                .font(.system(size: 44))
                .foregroundStyle(.orange)
            Text(L10n.Locked.title)
                .font(.title.weight(.semibold))
            Text(reason.summary)
                .font(.callout)
                .foregroundStyle(.muted)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 460)

            HStack(spacing: 12) {
                // "Unlock" when the user closed it themselves, "Try again"
                // when the vault refused — the same button, but a retry and a
                // deliberate reopen are not the same request.
                Button(reason.repairTitle) { Task { await retry() } }
                    .accentProminentButton()
                    .accessibilityIdentifier("locked.retry")
                #if os(macOS)
                // macOS only, and not for want of an iOS equivalent: iOS has
                // no Keychain Access app and no user-facing keychain at all.
                // An unavailable keychain there is repaired by unlocking the
                // device or reinstalling, neither of which an app can offer a
                // button for — so iOS shows the explanation and the retry
                // above, and stops there rather than pointing at nothing.
                if case .keychainUnavailable = reason {
                    Button(L10n.Locked.openKeychainAccess) {
                        Platform.openExternal(
                            URL(filePath: "/System/Applications/Utilities/Keychain Access.app")
                        )
                    }
                }
                #endif
                if reason == .keyMissingForExistingVault {
                    Button(L10n.Locked.pair) { pairing = makePairing() }
                        .accessibilityIdentifier("locked.pair")
                    // For the user with no device left to pair with (#349).
                    Button(L10n.Locked.restore) { session?.beginRestore() }
                        .disabled(session == nil)
                        .accessibilityIdentifier("locked.restore")
                }
            }
            .controlSize(.large)

            if reason == .keyMissingForExistingVault {
                Text(L10n.Locked.keyMissingCaption(device: Platform.deviceName))
                    .font(.caption)
                    .foregroundStyle(.muted)
                    .multilineTextAlignment(.center)
                    .frame(maxWidth: 460)
                if let session {
                    Divider().frame(maxWidth: 320)
                    let facts = CoreBridge.facts(in: session.location.directory)
                    VaultFactsView(facts: facts)
                    StartFreshButton(facts: facts) {
                        do {
                            try await session.startFresh()
                        } catch {
                            startFreshError = VaultRepairModel.reason(of: error)
                        }
                    }
                    Text(L10n.StartFresh.caption)
                        .font(.caption)
                        .foregroundStyle(.muted)
                        .multilineTextAlignment(.center)
                        .frame(maxWidth: 460)
                    if let startFreshError {
                        Text(startFreshError).font(.callout).foregroundStyle(.red)
                    }
                }
            }
        }
        .padding(40)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .sheet(item: $pairing.endingThePairingOnDismiss) { model in
            PairingView(model: model) { pairing = nil }
        }
    }

    /// As ``OnboardingView``'s: the relay and the process's account bearer
    /// when both are here, copy and paste with the reason shown when not.
    private func makePairing() -> PairingModel {
        .joining(
            relayURL: settings.relayURL.trimmed,
            account: session?.account,
            adopt: { [session] root, bundle in
                await session?.adoptPairing(root: root, bundle: bundle)
            }
        )
    }
}

#Preview {
    LockedView(reason: .keyMissingForExistingVault, retry: {}, session: nil)
}
