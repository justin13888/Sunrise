import Foundation

extension CoreBridge {
    /// The vault's format and migration history (`vault_diagnostics`), or
    /// `nil` when the core could not read them. Nonisolated: one short read
    /// under the core's own lock, with nothing of the actor's touched.
    nonisolated func vaultDiagnostics() -> String? {
        try? core.vaultDiagnostics()
    }
}

/// What Export Diagnostics writes: a zip of the core's log directory and a
/// few text files saying which build this is and what the vault has been
/// through, for a bug report.
///
/// Nothing in it is plaintext a user wrote. The logs went through the core's
/// redaction layer when they were written (`docs/10-cross-cutting/logging.md`
/// §6), and every text file is versions, times and commits.
///
/// Each text file is a ``Section``. A new kind of diagnostic is one more
/// section in ``sections(build:vault:)``; the archive's layout and the
/// writer do not change.
struct DiagnosticsBundle: Sendable {
    /// One text file at the archive's top level.
    struct Section: Equatable, Sendable {
        let fileName: String
        let contents: String
    }

    /// The archive's top-level folder, and where the log files go inside it.
    static let rootFolder = "Sunrise Diagnostics" // i18n-exempt: a folder name
    static let logsFolder = "logs"

    let sections: [Section]
    /// The folder whose files are copied under ``logsFolder``: the app's
    /// ``AppIdentity/logDirectory``.
    let logDirectory: URL

    /// The bundle for this app as it is now: its build report and, with a
    /// vault open, the vault's format and migration history.
    @MainActor
    static func current(
        bridge: CoreBridge?,
        identity: AppIdentity = .current,
        bundle: Bundle = .main
    ) -> DiagnosticsBundle {
        DiagnosticsBundle(
            sections: sections(
                build: AboutSection.report(bundle: bundle),
                vault: bridge?.vaultDiagnostics()
            ),
            logDirectory: identity.logDirectory
        )
    }

    /// The text files: `build.txt` always, `vault.txt` when a vault is open.
    static func sections(build: String, vault: String?) -> [Section] {
        var sections = [Section(fileName: "build.txt", contents: build)]
        if let vault {
            sections.append(Section(fileName: "vault.txt", contents: vault))
        }
        return sections
    }

    /// Write the archive to `destination`, replacing a file already there.
    ///
    /// The files are laid out in a temporary folder and zipped by
    /// `NSFileCoordinator`'s `.forUploading` read, the system's own zip
    /// writer on both platforms. A log directory that does not exist yet (the
    /// log could not be opened) gives an empty `logs` folder, not a failure:
    /// the build lines are worth sending on their own.
    func writeZip(to destination: URL, fileManager: FileManager = .default) throws {
        let staging = fileManager.temporaryDirectory
            .appending(path: "sunrise-diagnostics-\(UUID().uuidString)")
        defer { try? fileManager.removeItem(at: staging) }
        let root = staging.appending(path: Self.rootFolder)
        try stage(into: root, fileManager: fileManager)

        var coordinated: NSError?
        var failure: (any Error)?
        NSFileCoordinator().coordinate(
            readingItemAt: root, options: .forUploading, error: &coordinated
        ) { zip in
            do {
                if fileManager.fileExists(atPath: destination.path(percentEncoded: false)) {
                    try fileManager.removeItem(at: destination)
                }
                try fileManager.copyItem(at: zip, to: destination)
            } catch {
                failure = error
            }
        }
        if let error = coordinated ?? failure { throw error }
    }

    /// Lay the archive's files out under `root`.
    func stage(into root: URL, fileManager: FileManager = .default) throws {
        let logs = root.appending(path: Self.logsFolder)
        try fileManager.createDirectory(at: logs, withIntermediateDirectories: true)
        for section in sections {
            try Data(section.contents.utf8).write(to: root.appending(path: section.fileName))
        }
        let logPath = logDirectory.path(percentEncoded: false)
        let names = (try? fileManager.contentsOfDirectory(atPath: logPath)) ?? []
        for name in names.sorted() where !name.hasPrefix(".") {
            try fileManager.copyItem(
                at: logDirectory.appending(path: name), to: logs.appending(path: name)
            )
        }
    }

    /// "Sunrise Diagnostics 2026-12-15.zip", dated in the zone the user is in.
    static func suggestedFileName(now: Date = .now, zone: TimeZone = .current) -> String {
        let date = now.formatted(Date.ISO8601FormatStyle(timeZone: zone).year().month().day())
        return L10n.About.diagnosticsFile(date: date) + ".zip"
    }
}
