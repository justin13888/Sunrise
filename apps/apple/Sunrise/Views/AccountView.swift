import SwiftUI

/// Connection and account settings.
///
/// Offline is a supported configuration, not a degraded one, so nothing here
/// is presented as required. An empty relay URL means the vault is local and
/// complete; an empty issuer means a self-host relay that does not ask.
struct AccountView: View {
    @Bindable var settings: AppSettings
    let account: AccountModel
    @Bindable var notifications: NotificationPreferences
    let deviceID: String
    #if os(macOS)
    /// Whether ⌘⇧N reached the window server. macOS only: iOS has no global
    /// hotkey to report on, and its capture surfaces — the sheet, the Control
    /// Center control, the widget, the App Shortcut — cannot fail to register
    /// the way a contested key combination can, so there is nothing for a
    /// settings row to say about them.
    let hotkey: HotkeyStatus
    #endif
    /// The system's real answer, re-read rather than remembered.
    let authorization: NotificationAuthorization
    /// How many reminders the OS is holding for this Mac right now.
    let scheduledCount: Int
    let signIn: () async -> Void
    let allowNotifications: () async -> Void
    /// The keyboard preferences, for the one setting
    /// `docs/07-clients/parity-matrix.md` §Vim-mode opt-in puts on this screen.
    ///
    /// The same object the `?` cheat sheet binds to, deliberately: two entry
    /// points to one setting is a convenience, two copies of it is a bug.
    @Bindable var keyboard: KeyboardPreferences
    /// The open session, for the vault switcher and for sealing a root to a
    /// new device. Passed in by the shell, which is handed it by
    /// ``RootView``; optional only so a preview can stand this screen up
    /// without one, which is what hides the Vaults section.
    let session: SessionModel?
    /// What has access to this account. Optional for the same reason `session`
    /// is: a preview stands this screen up without an open vault, and a device
    /// list with no core behind it would render an empty list as a fact.
    let devices: DeviceListModel?
    /// The attachment cache, for Settings → Storage. Optional, and defaulted,
    /// for the reason `devices` is optional: a screen with no open vault has
    /// no cache to describe.
    var storage: AttachmentCacheModel?
    /// The day schedule, for Settings → Day schedule. Defaulted for the same
    /// reason; the Mac passes it and iOS does not yet.
    var daySchedule: DayScheduleModel?
    /// The scheduler, for one switch per kind of notification. Defaulted for
    /// the reason `storage` is: with no open vault there is no catalog policy
    /// to show, and the section is left out.
    var reminders: ReminderScheduler?

    @State private var pairing: PairingModel?
    @State private var newVaultName = ""
    @State private var addingVault = false
    @State private var switching = false

    var body: some View {
        Form {
            if let devices {
                DeviceListSection(model: devices)
            }
            vaultSection
            if let storage {
                StorageSection(model: storage)
            }

            Section(L10n.Account.sectionSync) {
                TextField(
                    L10n.Account.relayUrl,
                    text: $settings.relayURL,
                    prompt: Text(verbatim: "http://127.0.0.1:8443")
                )
                .textInput(.url)
                .textContentType(.URL)
                SettingsCaption(hint: L10n.Account.relayHint(device: Platform.deviceName),
                                refusal: settings.relayURLRefusal)
            }

            Section(L10n.Account.sectionAccount) {
                TextField(
                    L10n.Account.oidcIssuer,
                    text: $settings.oidcIssuer,
                    prompt: Text(verbatim: "https://issuer.example")
                )
                .textInput(.url)
                SettingsCaption(refusal: settings.oidcIssuerRefusal)
                TextField(L10n.Account.clientId, text: $settings.oidcClientID)
                    .textInput(.opaque)
                LabeledContent(L10n.Account.thisDevice, value: String(deviceID.prefix(16)))
                    .monospaced()
                accountRow
            }

            #if os(macOS)
            Section(L10n.Account.QuickCapture.title) {
                LabeledContent(L10n.Account.QuickCapture.shortcut) {
                    HStack(spacing: 8) {
                        Text("⌘⇧N").monospaced()
                        Image(systemName: hotkey.isActive
                            ? "checkmark.circle"
                            : "exclamationmark.triangle")
                            .foregroundStyle(hotkey.isActive ? .green : .orange)
                    }
                }
                Text(hotkey.explanation)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                // Named because `docs/07-clients/desktop.md` says quick capture
                // needs it. It does not: the shortcut is registered with
                // `RegisterEventHotKey`, which reserves one combination rather
                // than observing every keystroke. Saying so is better than a
                // settings screen that quietly contradicts the documentation.
                LabeledContent(L10n.Account.QuickCapture.accessibilityPermission) {
                    HStack(spacing: 8) {
                        Text(
                            HotkeyCenter.accessibilityIsTrusted
                                ? L10n.Account.QuickCapture.granted
                                : L10n.Account.QuickCapture.notGranted
                        )
                        .foregroundStyle(.secondary)
                        Button(L10n.Action.openSettings) { HotkeyCenter.openAccessibilitySettings() }
                    }
                }
                Text(L10n.Account.QuickCapture.accessibilityNotRequired)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            #endif

            keyboardSection

            notificationSections

            if let daySchedule {
                DayScheduleSections(model: daySchedule)
            }

            if let bridge = session?.bridge {
                SharedStreamsSection(bridge: bridge) { session?.shareRelayTarget() }
                ParkedOpsSection(bridge: bridge)
            }
        }
        .formStyle(.grouped)
        .macSheetFrame(width: 520)
        .padding(.vertical, 8)
        .sheet(item: $pairing.endingThePairingOnDismiss) { model in
            PairingView(model: model) { pairing = nil }
        }
        .alert(L10n.Vaults.addTitle, isPresented: $addingVault) {
            TextField(L10n.Vaults.name, text: $newVaultName)
            Button(L10n.Action.cancel, role: .cancel) { newVaultName = "" }
            Button(L10n.Action.add) {
                let name = newVaultName
                newVaultName = ""
                switchVault { await session?.addVault(named: name) }
            }
        } message: {
            Text(L10n.Vaults.addMessage)
        }
    }

    /// The vaults on this Mac, and the two things you can do about them.
    ///
    /// Absent entirely when the session has no registry — the unit tests and
    /// the UI-test harness's default run one fixed vault, and a switcher over a list of
    /// one it cannot change would be a control that does nothing.
    @ViewBuilder
    private var vaultSection: some View {
        if let session, let vaults = session.vaults {
            Section(L10n.Vaults.title) {
                Picker(L10n.Vaults.openVault, selection: selection(vaults)) {
                    ForEach(vaults.vaults) { vault in
                        Text(vault.name).tag(vault.id)
                    }
                }
                .disabled(switching)
                .accessibilityIdentifier("account.vaultPicker")

                Text(L10n.Vaults.switchCaption)
                    .font(.caption)
                    .foregroundStyle(.secondary)

                HStack(spacing: 12) {
                    Button(L10n.Vaults.addVault) { addingVault = true }
                        .disabled(switching)
                        .accessibilityIdentifier("account.addVault")
                    if switching {
                        ProgressView().controlSize(.small)
                    }
                    Spacer()
                    Button(L10n.Vaults.addDevice) { pairing = makePairing(session) }
                        .disabled(!canSponsor(session))
                        .accessibilityIdentifier("account.addDevice")
                }
                .formRowButtons()
                Text(
                    canSponsor(session)
                        ? L10n.Vaults.addDeviceCaption
                        : L10n.Vaults.cannotAddDeviceCaption(device: Platform.deviceName)
                )
                .font(.caption)
                .foregroundStyle(.secondary)
            }
        }
    }

    /// The picker writes through `SessionModel.switchTo`, never straight into
    /// the registry: selecting a vault the app has not opened yet would leave
    /// the list and the open core disagreeing about which vault this is.
    private func selection(_ vaults: VaultRegistry) -> Binding<String> {
        Binding(
            get: { vaults.selectedID },
            set: { id in
                guard let descriptor = vaults.vaults.first(where: { $0.id == id }) else { return }
                switchVault { await session?.switchTo(descriptor) }
            }
        )
    }

    private func switchVault(_ work: @escaping () async -> Void) {
        switching = true
        Task {
            await work()
            switching = false
        }
    }

    /// Whether this vault can issue another device's certificate.
    ///
    /// Two conditions, and the second is new with #105: there has to be an open
    /// vault, and it has to be one that holds the account's signing key. A vault
    /// that was itself added by pairing holds only the public half, so the last
    /// leg of a pairing it sponsored could not be produced — better to say so on
    /// the button than after eight legs of copying.
    ///
    /// Read off the session rather than the bridge because the bridge is an
    /// actor and this is a view body: ``SessionModel/canSponsorPairing`` is the
    /// snapshot taken when the vault opened.
    private func canSponsor(_ session: SessionModel) -> Bool {
        session.bridge != nil && session.canSponsorPairing
    }

    /// Over the relay when it and this account's bearer are both here, by
    /// copy and paste when not; the open vault signs through the bridge.
    private func makePairing(_ session: SessionModel) -> PairingModel {
        .sponsoring(
            through: session.bridge,
            relayURL: settings.relayURL.trimmed,
            bearer: account.accessToken
        )
    }

    /// `Settings → Keyboard`. One toggle, and it is the one the spec names.
    ///
    /// `docs/07-clients/parity-matrix.md` §Vim-mode opt-in calls for a settings
    /// toggle `keyboard.vim_mode`; the `?` cheat sheet carries the same switch,
    /// because that is where somebody asking "what are the keys" already is.
    /// Both bind to the same ``KeyboardPreferences``, so this is one setting
    /// with two entry points rather than two sources of truth — flip it here
    /// and the sheet is already showing the vim section.
    @ViewBuilder
    private var keyboardSection: some View {
        Section(L10n.Account.Keyboard.title) {
            Toggle(L10n.Account.Keyboard.vimMode, isOn: $keyboard.vimMode)
                .accessibilityIdentifier("account.vimMode")
            Text(L10n.Account.Keyboard.vimModeCaption(device: Platform.deviceName))
                .font(.caption)
                .foregroundStyle(.secondary)
            LabeledContent(L10n.Account.Keyboard.shortcutReference) {
                Text(L10n.Account.Keyboard.shortcutReferenceValue).foregroundStyle(.secondary)
            }
        }
    }

    /// `Settings → Notifications`, as `docs/08-features/notifications.md`
    /// specifies it: categories on or off, the global lead time, quiet hours,
    /// and which device is primary.
    ///
    /// Per-Stream lead times are the one item on that list which is not here.
    /// They are a field on the Stream entity — they describe the work, not the
    /// machine — so they belong in the stream editor beside the rest of it,
    /// and a copy on this screen would be a second place to set one value.
    @ViewBuilder
    private var notificationSections: some View {
        Section(L10n.Account.Notifications.title) {
            LabeledContent(L10n.Account.Notifications.systemPermission) {
                HStack(spacing: 8) {
                    Text(authorization.summary).foregroundStyle(.secondary)
                    Image(systemName: authorization.isActive
                        ? "checkmark.circle"
                        : "exclamationmark.triangle")
                        .foregroundStyle(authorization.isActive ? .green : .orange)
                    if authorization.canRequest {
                        Button(L10n.Account.Notifications.allow) { Task { await allowNotifications() } }
                    } else if !authorization.isActive {
                        Button(L10n.Action.openSettings) { Self.openNotificationSettings() }
                    }
                }
            }
            Text(authorization.explanation)
                .font(.caption)
                .foregroundStyle(.secondary)

            Toggle(
                L10n.Account.Notifications.remindOnDevice(device: Platform.deviceName),
                isOn: $notifications.isEnabled
            )
            Toggle(L10n.Account.Notifications.primaryDevice, isOn: $notifications.isPrimaryDevice)
            SettingsCaption(hint: L10n.Account.Notifications.primaryCaption, refusal: notifications.refusal)

            Picker(L10n.Account.Notifications.remindMe, selection: $notifications.leadMinutes) {
                ForEach(NotificationPreferences.leadChoices, id: \.self) { minutes in
                    Text(Self.leadLabel(minutes)).tag(minutes)
                }
            }
            Text(L10n.Account.Notifications.leadCaption)
                .font(.caption)
                .foregroundStyle(.secondary)

            LabeledContent(L10n.Account.Notifications.scheduledNow, value: "\(scheduledCount)")
                .foregroundStyle(.secondary)
        }

        if let reminders, let policy = reminders.catalogPolicy {
            NotificationKindsSection(policy: policy) { kind, on in
                Task { await reminders.setKind(kind, enabled: on) }
            }
        }

        Section(L10n.Account.QuietHours.title) {
            Toggle(L10n.Account.QuietHours.silence, isOn: $notifications.quietHoursEnabled)
            Picker(L10n.Account.QuietHours.from, selection: $notifications.quietStartMinutes) { clockChoices }
                .disabled(!notifications.quietHoursEnabled)
            Picker(L10n.Account.QuietHours.until, selection: $notifications.quietEndMinutes) { clockChoices }
                .disabled(!notifications.quietHoursEnabled)
            Picker(L10n.Account.QuietHours.policy, selection: $notifications.quietPolicyIsDrop) {
                Text(L10n.Account.QuietHours.hold).tag(false)
                Text(L10n.Account.QuietHours.drop).tag(true)
            }
            .disabled(!notifications.quietHoursEnabled)
            Text(L10n.Account.QuietHours.caption)
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    @ViewBuilder
    private var clockChoices: some View {
        ForEach(NotificationPreferences.clockChoices, id: \.self) { minutes in
            Text(NotificationPreferences.clockLabel(minutesPastMidnight: minutes)).tag(minutes)
        }
    }

    private static func leadLabel(_ minutes: Int) -> String {
        minutes == 0
            ? L10n.Account.Notifications.leadAtTime
            : L10n.Account.Notifications.leadMinutes(minutes: minutes)
    }

    /// The pane where a refused permission is granted again.
    private static func openNotificationSettings() {
        guard let url = URL(
            string: "x-apple.systempreferences:com.apple.preference.notifications"
        ) else { return }
        Platform.openExternal(url)
    }

    @ViewBuilder
    private var accountRow: some View {
        switch account.state {
        case .signedOut:
            Button(L10n.SignIn.signIn) { Task { await signIn() } }
                .disabled(!settings.canSignIn)
        case .awaitingBrowser:
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text(L10n.SignIn.awaitingBrowser)
            }
        case let .signedIn(expiresAtMs):
            LabeledContent(L10n.SignIn.signedIn) {
                HStack(spacing: 12) {
                    Text(expiry(expiresAtMs))
                        .foregroundStyle(.secondary)
                    Button(L10n.SignIn.signOut, role: .destructive) { account.signOut() }
                }
            }
        case let .failed(message):
            VStack(alignment: .leading, spacing: 6) {
                Label(message, systemImage: "exclamationmark.triangle")
                    .foregroundStyle(.orange)
                Button(L10n.Action.tryAgain) { Task { await signIn() } }
                    .disabled(!settings.canSignIn)
            }
        }
        // What the screen says about the last sign-out is one value on the
        // model, switched over here in full. There is no rule left at this
        // site to get wrong: no ordering, no pair of conditions that overlap,
        // and no way to render both rows or neither. Which case wins is
        // ``AccountModel/signOutDisclosure``, where a test reaches it.
        switch account.signOutDisclosure {
        case .none:
            EmptyView()
        case let .incomplete(message):
            SignOutIncompleteRow(message: message, account: account)
        case .retry:
            SignOutRetryRow(account: account)
        }
        // The way out of a refusal the user has retired: the one combination
        // the switch says nothing about while the credential is still stored.
        if account.offersBareSignOut {
            Button(L10n.SignIn.signOut) { account.signOut() }
        }
    }

    private func expiry(_ ms: UInt64) -> String {
        let date = Date(timeIntervalSince1970: Double(ms) / 1000)
        return L10n.SignIn.expires(date: date.formatted(date: .abbreviated, time: .shortened))
    }
}

/// The words the two sign-out rows carry.
///
/// Outside the bodies because what the disclosure NAMES is a decision — "the
/// stored credential", not "the refresh token", which a public client may
/// never have had — and a body no test can evaluate cannot pin a decision. A
/// `String` can.
enum SignOutCopy {
    /// The headline: the device the session ended on, and the Keychain's own
    /// refusal quoted. `@MainActor` for ``Platform/deviceName``, which reads
    /// `UIDevice.current` and is isolated for it.
    @MainActor
    static func incompleteHeadline(message: String) -> String {
        L10n.SignIn.signOutIncompleteHeadline(device: Platform.deviceName, message: message)
    }

    /// What it costs, and what to do about it.
    static var incompleteCaption: String { L10n.SignIn.signOutIncompleteCaption }

    /// The same instruction, for the reader who has already acknowledged the
    /// headline and does not need it shouted twice.
    static var retryCaption: String { L10n.SignIn.signOutRetryCaption }
}

/// What a sign-out could not do: the Keychain kept the credential.
///
/// A file-scope view rather than another `@ViewBuilder` var on ``AccountView``
/// because that type's body is the constrained one here, and because this reads
/// the way ``DeviceListSection``'s revocation disclosure does — the fact, what
/// it costs, and the actions that are honest about it.
///
/// It carries its own **Sign out** because the screen's other one does not
/// reach here: ``AccountView/accountRow`` renders that button in the
/// `.signedIn` arm alone, and this row renders under `.signedOut` and
/// `.failed`. A caption telling the user to sign out again with no control to
/// do it with would be an instruction the app does not offer.
private struct SignOutIncompleteRow: View {
    let message: String
    let account: AccountModel

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Label(
                SignOutCopy.incompleteHeadline(message: message),
                systemImage: "exclamationmark.triangle"
            )
            .foregroundStyle(.orange)
            Text(SignOutCopy.incompleteCaption)
                .font(.caption)
                .foregroundStyle(.secondary)
            HStack(spacing: 12) {
                Button(L10n.SignIn.signOut) { account.signOut() }
                Button(L10n.Action.dismiss) { account.dismissSignOutIncomplete() }
            }
            .formRowButtons()
        }
        .accessibilityIdentifier("account.signOutIncomplete")
    }
}

/// The retry an acknowledged disclosure leaves behind.
///
/// ``AccountModel/dismissSignOutIncomplete()`` clears the message, not the
/// fact: the credential is still in the Keychain, and the caption the user
/// just dismissed told them to unlock it and sign out again. Without this row
/// the dismissal would destroy the only control that re-runs `store.clear()`,
/// so acknowledging the warning would retire the affordance it tells the user
/// to use.
///
/// It carries a **Dismiss** of its own for the opposite reason: otherwise it
/// renders for the remainder of the process, clearing only on a `clear()` or
/// a `save()` that succeeds — neither of which ever comes for the one user it
/// exists for, who cannot unlock the Keychain.
///
/// It renders under `.signedOut`, `.failed` **and** `.awaitingBrowser` — every
/// state whose own arm of ``AccountView/accountRow`` carries no **Sign out**,
/// as ``AccountModel/signOutDisclosure`` decides. The third needs saying: that
/// is not an idle screen but a login suspended in the browser, and the
/// caption's promise — unlock, then Sign out here — holds there only because
/// ``AccountModel/signOut()`` ends that login too, so the token it comes back
/// with is dropped rather than saved over the removal.
private struct SignOutRetryRow: View {
    let account: AccountModel

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(SignOutCopy.retryCaption)
                .font(.caption)
                .foregroundStyle(.secondary)
            HStack(spacing: 12) {
                Button(L10n.SignIn.signOut) { account.signOut() }
                Button(L10n.Action.dismiss) { account.dismissSignOutRetry() }
            }
            .formRowButtons()
        }
        .accessibilityIdentifier("account.signOutRetry")
    }
}
