import XCTest

/// Run `audit`, and once more after `pause` if XCTest gave up on it. Every
/// accessibility audit of these suites goes through this.
///
/// "Audit failed to complete in time" is the auditor's verdict on its own run,
/// not a finding. XCTest stops each one after about 15 s, which a caller cannot
/// change, and on CI those that end take 2 to 14 s. On that error alone it is
/// run again, and once: a second one fails the test.
///
/// Not at once, for the runner is still as slow then. In CI run 52589081352 both
/// runs of the iPad's first audit ran out of time within 30 s, four minutes
/// after its simulator had booted; 40 s later the next audit there took 6 s.
/// Smaller audits help little there: nine tenths of the time goes on stepping
/// the text size, which one type alone needs as much as all of them.
///
/// A finding is no error. The auditor hands it to a handler, which `audit`
/// keeps outside itself, so what the first run found still fails the test,
/// whether or not the second finds it again.
@MainActor
func onceMoreIfTheAuditTimedOut(
    after pause: TimeInterval = 40,
    _ audit: () throws -> Void
) throws {
    do {
        try audit()
    } catch let error as NSError
        where error.domain == "com.apple.xcode.xctest.accessibilityAudit" && error.code == -56 {
        print("The accessibility audit did not finish in time. It runs once more in \(pause) s.")
        Thread.sleep(forTimeInterval: pause)
        try audit()
    }
}
