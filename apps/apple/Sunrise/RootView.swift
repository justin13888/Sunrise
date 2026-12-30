import SwiftUI

/// What the window shows, decided by the session phase.
///
/// The four cases are kept apart on screen because they are apart in reality:
/// a first run has nothing to lose, a locked vault has everything to lose, and
/// a failure is neither.
struct RootView: View {
    let session: SessionModel
    let surfaces: AppSurfaces
    /// The share link this window took from ``AppSurfaces/shareInbox`` and is presenting.
    @State private var acceptingShare: ShareInvite?

    var body: some View {
        Group {
            switch session.phase {
            case .starting:
                // Transient by construction, and it has to stay that way: the
                // `.task` below fires once for the life of this window, so
                // nothing here would ever call `start()` a second time. Every
                // route into `.starting` — `start`, `switchTo`,
                // `adoptPairing` — drives itself out again on the same call,
                // and `lock()` lands on `.locked(.lockedByUser)` rather than
                // here for exactly this reason.
                ProgressView(L10n.Root.opening)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            case .firstRun:
                // The session goes down with it: "Pair with that device"
                // adopts a vault root, which is a thing only the session can
                // do.
                OnboardingView(create: session.createVault, session: session)
            case let .locked(reason):
                LockedView(reason: reason, retry: session.start, session: session)
            case .unlocked:
                if let bridge = session.bridge {
                    VaultShell(bridge: bridge, session: session, surfaces: surfaces)
                        // The menu bar item, the capture panel and the
                        // reminder schedule need the same open vault this
                        // window is using, and this is the first moment there
                        // is one.
                        //
                        // Keyed on the bridge's identity: switching vaults
                        // opens a different `Core`, and the three surfaces
                        // above have to be rebuilt against it. Without the id
                        // this would not re-run if SwiftUI ever reused the
                        // view — and the surfaces would go on writing to a
                        // core that has been shut down.
                        .task(id: ObjectIdentifier(bridge)) {
                            surfaces.attach(bridge: bridge, session: session)
                            // The OS zone first, so the first schedule and
                            // every screen read in the zone the device is in.
                            await surfaces.timeZone?.start()
                            await surfaces.reminders?.start()
                            // Recurrence, from here on, without anyone opening
                            // a screen. Keyed on the same bridge identity as
                            // the rest: the timer belongs to the `Core`, so a
                            // vault switch has to start a new one rather than
                            // inherit the old one's.
                            await surfaces.startRoutineTimer()
                            // Search follows the content language from here
                            // on, whichever device changes it.
                            try? await bridge.startSearchUpkeep()
                            // Places, last: after the scheduler has read the
                            // catalog policy an arrival is posted under. Does
                            // nothing until the user opts in on this device;
                            // opted in, it asks the OS for every region's
                            // state, which is how presence is rebuilt, then
                            // re-selects as the vault changes, for as long as
                            // this vault is the open one.
                            await surfaces.places?.start()
                            await surfaces.places?.follow()
                        }
                        // A share link's accept sheet, over the open vault on
                        // either platform. Here rather than with `onOpenURL`
                        // below: a link that arrives while the vault is
                        // locked waits for the unlock, because opening a
                        // grant needs the vault's identity key.
                        //
                        // Taken into this window's own state, as the shell
                        // takes its requests: with several macOS windows
                        // open, only the first to take the invite presents
                        // it, and dismissing it touches no other window.
                        // `initial` so a link that waited out the lock is
                        // taken when the vault opens.
                        .onChange(of: surfaces.shareInbox, initial: true) { _, _ in
                            if let invite = surfaces.shareInbox.take() { acceptingShare = invite }
                        }
                        .sheet(item: $acceptingShare) { invite in
                            if let calls = session.shareCalls() {
                                ShareAcceptView(invite: invite, calls: calls) {
                                    acceptingShare = nil
                                }
                            }
                        }
                }
            case let .failed(message):
                // A vault that would not open for a reason the core names
                // gets its remedies (#1115); anything else is a failure
                // nothing on screen can mend.
                if let repair = session.openFailure.model {
                    VaultOpenFailureView(model: repair)
                } else {
                    ContentUnavailableView(
                        L10n.Root.failedTitle,
                        systemImage: "exclamationmark.triangle",
                        description: Text(message)
                    )
                }
            }
        }
        .task { await session.start() }
        // The widgets are drawn by another process that has no lock of its
        // own. Whenever this window stops showing an open vault — a lock, a
        // sign-out, a failure, the first beat of a switch — they stop showing
        // one too. Everything else bound to the vault lets go with them: a
        // surface still holding the closed core holds the vault's lock, and
        // the same vault could be neither reopened nor set aside (#1462).
        .onChange(of: session.phase) { _, phase in
            guard phase != .unlocked else { return }
            surfaces.widgets?.withdraw()
            surfaces.releaseVault()
        }
        // The recovery ceremony, over whatever the window is showing.
        //
        // Presented here rather than inside `VaultShell` for the reason
        // `SessionModel` gives: the two shells are a layout apart, and a
        // ceremony that existed on one platform would be #181 again one
        // platform along. It appears exactly once per vault, immediately after
        // `createVault`, because that is the moment the vault becomes the only
        // place `ID_D_priv` exists.
        .sheet(item: Binding(
            get: { session.recoveryCeremony },
            set: { if $0 == nil { session.endRecoveryCeremony() } }
        )) { model in
            RecoveryCodeView(model: model) { session.endRecoveryCeremony() }
        }
        // The recovery-code restore, over whatever the window is showing, for
        // the same reason: a restore that succeeds opens the vault, which
        // replaces the screen it started from, and its aftercare must stay.
        .sheet(item: Binding(
            get: { session.restoration.model },
            set: { if $0 == nil { session.endRestore() } }
        )) { model in
            RestoreFromCodeView(
                model: model,
                bridge: session.bridge,
                newCode: { session.newCodeCeremony() },
                dismiss: { session.endRestore() }
            )
        }
        // Every `sunrise://` link the OS hands this process arrives here.
        // Attached to the window's root rather than to a scene that may not
        // exist: a link that arrives while Sunrise is closed opens this window
        // to deliver it, which is exactly what a tapped reminder should do.
        //
        // Anything the parser refuses is dropped in silence, per
        // `docs/07-clients/interaction-patterns.md`. A share link the parser
        // reads but this account cannot open is not: the accept sheet says
        // why, because the person holding it has someone to ask.
        .onOpenURL { surfaces.follow($0) }
        #if os(macOS)
        .modifier(IsVaultWindow(windows: surfaces.windows))
        #endif
    }
}

/// A dismissible line of explanation. Not an error: what it reports has
/// already happened.
struct NoteBanner: View {
    let text: String
    let dismiss: () -> Void

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "info.circle")
            Text(text).font(.callout)
            Spacer()
            Button(L10n.Action.dismiss, systemImage: "xmark", action: dismiss)
                .labelStyle(.iconOnly)
                .buttonStyle(.plain)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(.quaternary.opacity(0.5))
    }
}
