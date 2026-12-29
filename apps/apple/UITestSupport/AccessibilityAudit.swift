import XCTest

/// Run `audit`, and once more if XCTest gave up on it. Every accessibility
/// audit of these suites goes through this.
///
/// "Audit failed to complete in time" is the auditor's verdict on its own run
/// on a slow machine, not a finding, and the caller cannot set its limit (CI
/// run 49247268315, and `TimeAwayUITests` on master 709808ff). On that error
/// alone, and once: a second one fails the test.
///
/// A finding is no error. The auditor hands it to a handler, which `audit`
/// keeps outside itself, so what the first run found still fails the test,
/// whether or not the second finds it again.
@MainActor
func onceMoreIfTheAuditTimedOut(_ audit: () throws -> Void) throws {
    do {
        try audit()
    } catch let error as NSError
        where error.domain == "com.apple.xcode.xctest.accessibilityAudit" && error.code == -56 {
        print("The accessibility audit did not finish in time. It runs once more.")
        try audit()
    }
}
