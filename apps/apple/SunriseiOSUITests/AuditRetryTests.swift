import XCTest

/// When an accessibility audit is run again. No screen is needed, so nothing is
/// launched.
@MainActor
final class AuditRetryTests: XCTestCase {
    private struct OtherError: Error {}

    private func error(_ code: Int, domain: String = "com.apple.xcode.xctest.accessibilityAudit") -> Error {
        NSError(domain: domain, code: code)
    }

    /// The runs made when each ends as `ends` says, and whether it threw.
    private func runs(ending ends: [Error?]) -> (Int, Bool) {
        var runs = 0
        do {
            try onceMoreIfTheAuditTimedOut(after: 0) {
                defer { runs += 1 }
                if let error = ends[runs] { throw error }
            }
            return (runs, false)
        } catch {
            return (runs, true)
        }
    }

    func testOnlyATimeoutIsRunAgainAndOnlyOnce() {
        XCTAssert(runs(ending: [nil]) == (1, false), "an audit that ended")
        XCTAssert(runs(ending: [error(-56), nil]) == (2, false), "one that timed out")
        XCTAssert(runs(ending: [error(-56), error(-56)]) == (2, true), "twice")
        XCTAssert(runs(ending: [error(-1)]) == (1, true), "another error of the auditor's")
        XCTAssert(runs(ending: [error(-56, domain: "another")]) == (1, true), "another domain")
        XCTAssert(runs(ending: [OtherError()]) == (1, true), "another error")
    }

    /// What the first run found is still there after the second.
    func testAFindingOfTheRunThatTimedOutIsKept() throws {
        var found: [String] = []
        try onceMoreIfTheAuditTimedOut(after: 0) {
            guard found.isEmpty else { return }
            found.append("text is clipped")
            throw error(-56)
        }
        XCTAssertEqual(found, ["text is clipped"])
    }
}
