import Foundation

/// Starts the core's log, the first thing either app does at launch.
///
/// The core writes NDJSON to `sunrise.ndjson` in ``AppIdentity/logDirectory``
/// (`~/Library/Logs/Sunrise Dev/` for a Debug build on a Mac), rolled at
/// 16 MiB with five older files kept, through the same redacting subscriber
/// the CLI uses, so no plaintext a user wrote reaches it. Starting it also
/// installs the panic hook that writes `core.panic` before a release build
/// aborts, and writes one `app.start` line naming this build.
///
/// A failure to open the file is not the app's problem: it runs on without a
/// log, as the CLI does.
enum AppLogging {
    static func start(identity: AppIdentity = .current, bundle: Bundle = .main) {
        try? initLogging(
            logDir: identity.logDirectory.path(percentEncoded: false),
            appVersion: AboutSection.bundleString("CFBundleShortVersionString", in: bundle),
            appBuild: AboutSection.bundleString("CFBundleVersion", in: bundle),
            appCommit: AboutSection.bundleString("SunriseCommit", in: bundle)
        )
    }
}
