import Foundation
import Testing

@testable import Sunrise

/// Settings › About's **Copy build info**: the core's `build_report` over the
/// running bundle, so a pasted report names the commit and the vault format.
@MainActor
struct AboutSectionTests {
    @Test func theCopiedReportNamesTheCoreCommitAndVaultFormat() {
        let core = coreBuildInfo()
        let report = AboutSection.report()
        #expect(report.hasPrefix("Sunrise "))
        #expect(report.contains("core \(core.coreVersion)"))
        #expect(report.contains("Commit \(core.commit)"))
        #expect(report.contains("(dirty)") == core.dirty)
        #expect(report.contains("Storage v\(core.storageV)"))
    }

    @Test func aMissingInfoPlistKeyReadsAsAQuestionMark() {
        #expect(AboutSection.bundleString("SunriseNoSuchKey") == "?")
    }
}
