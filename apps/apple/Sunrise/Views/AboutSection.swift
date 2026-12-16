import SwiftUI

/// Settings → About: which build this is, so a bug report can name the exact
/// commit behind it.
///
/// The version and build number are the bundle's; the commit and the vault
/// format are the core's (`core_build_info`), which is what reads and writes
/// the vault. **Copy build info** copies `build_report`, the same lines a
/// failed vault open's diagnostics start with, so the two never disagree.
struct AboutSection: View {
    private let core = coreBuildInfo()

    @State private var copied = false

    var body: some View {
        Section(L10n.About.title) {
            LabeledContent(L10n.About.version, value: Self.bundleString("CFBundleShortVersionString"))
            LabeledContent(L10n.About.build, value: Self.bundleString("CFBundleVersion"))
            LabeledContent(L10n.About.commit) {
                Text(verbatim: core.dirty ? L10n.About.commitDirty(commit: core.commit) : core.commit)
                    .monospaced()
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .textSelection(.enabled)
                    // A form row's value is drawn in the system's secondary
                    // label colour, under 4.5:1 on a light form.
                    .foregroundStyle(.muted)
            }
            .accessibilityIdentifier("about-commit")
            LabeledContent(
                L10n.About.storage,
                value: L10n.About.storageValue(version: String(core.storageV))
            )
            Button(copied ? L10n.About.copied : L10n.About.copy) {
                PlatformPasteboard.set(Self.report())
                copied = true
            }
            .accessibilityIdentifier("copy-build-info")
        }
        .task(id: copied) {
            guard copied else { return }
            try? await Task.sleep(for: .seconds(2))
            copied = false
        }
    }

    /// What **Copy build info** copies: `build_report` over this bundle.
    static func report(bundle: Bundle = .main) -> String {
        buildReport(
            appVersion: bundleString("CFBundleShortVersionString", in: bundle),
            appBuild: bundleString("CFBundleVersion", in: bundle),
            appCommit: bundleString("SunriseCommit", in: bundle)
        )
    }

    /// The bundle's Info.plist string for `key`, or `?` when it has none.
    static func bundleString(_ key: String, in bundle: Bundle = .main) -> String {
        (bundle.object(forInfoDictionaryKey: key) as? String) ?? "?"
    }
}
