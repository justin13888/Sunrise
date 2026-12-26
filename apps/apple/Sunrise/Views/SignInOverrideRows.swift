import SwiftUI

/// The account section's rows below the sign-in button: why the relay could
/// not supply the sign-in settings, and the issuer and client ID fields that
/// override what it publishes.
///
/// The relay publishes both at `GET /api/v1/meta`, so the fields are folded
/// away under Advanced, and open by themselves on a value the user typed so
/// an override is never hidden.
struct SignInOverrideRows: View {
    @Bindable var settings: AppSettings
    @State private var showsAdvanced = false

    var body: some View {
        if let problem = settings.signInProblem {
            Label(problem, systemImage: "exclamationmark.triangle")
                .foregroundStyle(.orange)
        }
        FoldingGroup(title: L10n.Account.advanced, isExpanded: $showsAdvanced) {
            TextField(
                L10n.Account.oidcIssuer,
                text: $settings.oidcIssuer,
                prompt: Text(verbatim: "https://issuer.example")
            )
            .textInput(.url)
            SettingsCaption(refusal: settings.oidcIssuerRefusal)
            TextField(L10n.Account.clientId, text: $settings.oidcClientID)
                .textInput(.opaque)
            Text(L10n.Account.oidcOverrideHint)
                .font(.caption)
                .foregroundStyle(.muted)
        }
        .onAppear { if settings.hasSignInOverride { showsAdvanced = true } }
    }
}
