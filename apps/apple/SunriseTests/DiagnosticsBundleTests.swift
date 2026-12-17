import Foundation
import Testing

@testable import Sunrise

/// What Export Diagnostics writes (`DiagnosticsBundle`): the text sections,
/// the log files beside them, and a zip of the lot.
struct DiagnosticsBundleTests {
    private func scratch() throws -> URL {
        let dir = FileManager.default.temporaryDirectory
            .appending(path: "diagnostics-tests-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    @Test
    func theVaultSectionIsThereOnlyWithAVault() {
        #expect(DiagnosticsBundle.sections(build: "b", vault: nil).map(\.fileName) == ["build.txt"])
        #expect(
            DiagnosticsBundle.sections(build: "b", vault: "v").map(\.fileName)
                == ["build.txt", "vault.txt"]
        )
    }

    @Test
    func stagingWritesTheSectionsAndCopiesEveryLogFile() throws {
        let dir = try scratch()
        defer { try? FileManager.default.removeItem(at: dir) }
        let logs = dir.appending(path: "Logs")
        try FileManager.default.createDirectory(at: logs, withIntermediateDirectories: true)
        try Data("{\"ev\":\"app.start\"}\n".utf8).write(to: logs.appending(path: "sunrise.ndjson"))
        try Data("old\n".utf8).write(to: logs.appending(path: "sunrise.ndjson.1"))

        let bundle = DiagnosticsBundle(
            sections: DiagnosticsBundle.sections(build: "Sunrise 1.0 (1)", vault: "storage_v 61"),
            logDirectory: logs
        )
        let root = dir.appending(path: "out")
        try bundle.stage(into: root)

        let read = { (name: String) in try String(contentsOf: root.appending(path: name), encoding: .utf8) }
        #expect(try read("build.txt") == "Sunrise 1.0 (1)")
        #expect(try read("vault.txt") == "storage_v 61")
        let copied = try FileManager.default.contentsOfDirectory(
            atPath: root.appending(path: DiagnosticsBundle.logsFolder).path(percentEncoded: false)
        )
        #expect(copied.sorted() == ["sunrise.ndjson", "sunrise.ndjson.1"])
    }

    @Test
    func aMissingLogDirectoryStillGivesAnArchive() throws {
        let dir = try scratch()
        defer { try? FileManager.default.removeItem(at: dir) }
        let bundle = DiagnosticsBundle(
            sections: DiagnosticsBundle.sections(build: "b", vault: nil),
            logDirectory: dir.appending(path: "never-made")
        )
        let zip = dir.appending(path: "d.zip")
        try bundle.writeZip(to: zip)
        // Written twice: the second replaces the first.
        try bundle.writeZip(to: zip)
        let head = try Data(contentsOf: zip).prefix(2)
        #expect(head == Data("PK".utf8))
    }

    @Test
    func theSuggestedNameIsDatedAndAZip() throws {
        let name = DiagnosticsBundle.suggestedFileName(
            now: Date(timeIntervalSince1970: 1_700_000_000), zone: try #require(TimeZone(identifier: "UTC"))
        )
        #expect(name.hasSuffix("2023-11-14.zip"))
    }
}
