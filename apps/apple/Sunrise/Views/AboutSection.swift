import SwiftUI
import UniformTypeIdentifiers

/// Settings → About: which build this is, so a bug report can name the exact
/// commit behind it.
///
/// The version and build number are the bundle's; the commit and the vault
/// format are the core's (`core_build_info`), which is what reads and writes
/// the vault. **Copy build info** copies `build_report`, the same lines a
/// failed vault open's diagnostics start with, so the two never disagree.
///
/// On iOS it also offers **Export diagnostics…**, the Mac's Help → Export
/// Diagnostics…: ``DiagnosticsBundle`` as a zip, saved through the system's
/// file picker.
struct AboutSection: View {
    /// The open vault, whose format and migration history the diagnostics
    /// include. `nil` with none open; the export still has the logs.
    var bridge: CoreBridge?

    private let core = coreBuildInfo()

    @State private var copied = false
    #if os(iOS)
    @State private var archive: DiagnosticsArchive?
    @State private var exportFailure: String?
    #endif

    var body: some View {
        Section(L10n.About.title) {
            LabeledContent(L10n.About.version, value: Self.bundleString("CFBundleShortVersionString"))
            LabeledContent(L10n.About.build, value: Self.bundleString("CFBundleVersion"))
            // The core is its own version train (ADR-0064), so the app's version
            // does not say which core a report came from.
            LabeledContent(L10n.About.core, value: core.coreVersion)
                .accessibilityIdentifier("about-core")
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
            #if os(iOS)
            Button(L10n.About.exportDiagnostics) { prepareArchive() }
                .accessibilityIdentifier("export-diagnostics")
            #endif
        }
        .task(id: copied) {
            guard copied else { return }
            try? await Task.sleep(for: .seconds(2))
            copied = false
        }
        #if os(iOS)
        .fileExporter(
            isPresented: Binding(get: { archive != nil }, set: { if !$0 { archive = nil } }),
            document: archive,
            contentType: .zip,
            defaultFilename: DiagnosticsBundle.suggestedFileName()
        ) { result in
            if case let .failure(error) = result { exportFailure = error.localizedDescription }
        }
        .alert(
            L10n.About.diagnosticsFailed,
            isPresented: Binding(get: { exportFailure != nil }, set: { if !$0 { exportFailure = nil } })
        ) {} message: {
            Text(exportFailure ?? "")
        }
        #endif
    }

    #if os(iOS)
    /// Write the zip to a temporary file, then offer it to the file picker.
    private func prepareArchive() {
        let bundle = DiagnosticsBundle.current(bridge: bridge)
        Task {
            let zip = FileManager.default.temporaryDirectory
                .appending(path: DiagnosticsBundle.suggestedFileName())
            do {
                try await Task.detached { try bundle.writeZip(to: zip) }.value
                archive = DiagnosticsArchive(url: zip)
            } catch {
                exportFailure = error.localizedDescription
            }
        }
    }
    #endif

    /// What **Copy build info** copies: `build_report` over this bundle.
    /// `nonisolated`: it only reads the bundle, and `AppLogging.start` and the
    /// diagnostics bundle call it off the main actor, which a `View` member
    /// otherwise belongs to (Xcode 26 rejects the call in a Release archive).
    nonisolated static func report(bundle: Bundle = .main) -> String {
        buildReport(
            appVersion: bundleString("CFBundleShortVersionString", in: bundle),
            appBuild: bundleString("CFBundleVersion", in: bundle),
            appCommit: bundleString("SunriseCommit", in: bundle)
        )
    }

    /// The bundle's Info.plist string for `key`, or `?` when it has none.
    nonisolated static func bundleString(_ key: String, in bundle: Bundle = .main) -> String {
        (bundle.object(forInfoDictionaryKey: key) as? String) ?? "?"
    }
}

#if os(iOS)
/// The written diagnostics zip, as the document `fileExporter` saves.
struct DiagnosticsArchive: FileDocument {
    static let readableContentTypes: [UTType] = [.zip]

    let url: URL

    init(url: URL) {
        self.url = url
    }

    /// Never read back: the archive is only ever exported.
    init(configuration _: ReadConfiguration) throws {
        throw CocoaError(.featureUnsupported)
    }

    func fileWrapper(configuration _: WriteConfiguration) throws -> FileWrapper {
        try FileWrapper(url: url)
    }
}
#endif
