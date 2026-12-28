import Foundation
import Testing

@testable import Sunrise

/// Settings › Sync says whether anything is missing or forked (ADR-0086).
@MainActor
struct SyncHealthLinesTests {
    private func snapshot(
        _ state: SyncState = .live,
        needsUpdate: [StreamNeedsUpdate] = [],
        findings: [SyncFindingItem] = [],
        whole: Bool = false
    ) -> SyncSnapshot {
        SyncSnapshot(
            state: state, outboxPending: 0, peerDevices: 1, lastSyncMs: nil,
            needsUpdate: needsUpdate, findings: findings, nothingKnownMissing: whole
        )
    }

    private let garden = FindingStream(stream: "str_1", name: "Garden", isAccountRecords: false)
    private let records = FindingStream(stream: "str_2", name: nil, isAccountRecords: true)

    @Test
    func aWholeVaultSaysThatNothingIsKnownToBeMissing() {
        let lines = SyncHealthLine.lines(snapshot(whole: true))
        #expect(lines.map(\.text) == ["Nothing is known to be missing."])
        #expect(lines.map(\.tone) == [.fine])
        #expect(SyncHealthLine.lines(nil).map(\.text) == ["Checking…"])
        #expect(SyncHealthLine.lines(snapshot(.catchingUp)).map(\.text) == ["Changes are still arriving."])
    }

    @Test
    func eachFindingIsASentenceThatNamesItsStream() {
        let lines = SyncHealthLine.lines(snapshot(findings: [
            .unfillable,
            .missingOps(count: 1),
            .missingOps(count: 3),
            .forked(stream: garden),
            .relayBehind(stream: records, repair: .sending),
            .relayBehind(stream: garden, repair: .stuck),
            .relayBehind(stream: garden, repair: .restored),
            .skipped(count: 1)
        ]))
        #expect(lines.map(\.tone) == [.alert, .alert, .alert, .alert, .working, .alert, .fine, .fine])
        #expect(Set(lines.map(\.id)).count == lines.count, "no two say the same")
        #expect(lines[1].text.hasPrefix("1 change is missing here."))
        #expect(lines[2].text.hasPrefix("3 changes are missing here."))
        #expect(lines[3].text.contains("two different histories of Garden"))
        #expect(lines[4].text.contains("your account's records"))
        #expect(lines[7].text.contains("Nothing is missing there"))
    }

    @Test
    func twoStreamsWithNoNameAreSaidOnce() {
        let unnamed = ["str_3", "str_4"].map {
            SyncFindingItem.forked(stream: FindingStream(stream: $0, name: nil, isAccountRecords: false))
        }
        #expect(SyncHealthLine.lines(snapshot(findings: unnamed)).count == 1)
    }

    /// A stream that waits for an update of Sunrise is not nothing either.
    @Test
    func aStreamThatNeedsAnUpdateIsSaidHereToo() {
        let stream = StreamNeedsUpdate(
            stream: "str_1", name: "Garden", granterIdentityId: nil, isAccountRecords: false
        )
        let lines = SyncHealthLine.lines(snapshot(needsUpdate: [stream]))
        #expect(lines.count == 1)
        #expect(lines.first?.text.contains("Garden") == true)
        #expect(lines.first?.tone == .alert)
    }

    /// The whole way: a new vault, over the real seam.
    @Test
    func aNewVaultIsWhole() async throws {
        let vault = try await TestVault()
        let model = SyncStatusModel()
        await model.refresh(from: vault.bridge)
        #expect(SyncHealthLine.lines(model.snapshot).map(\.tone) == [.fine])
        await vault.bridge.shutdown()
    }
}
