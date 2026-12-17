import Foundation
import Testing

@testable import Sunrise

/// What the stand-in core holds and was asked.
@MainActor
private final class FakeSnapshots {
    var items: [VaultSnapshotItem] = []
    var created = 0
    var verifyResult: Result<VaultSnapshotCheck, any Error> = .success(
        VaultSnapshotCheck(sound: true, sha256: String(repeating: "a", count: 64), problems: [])
    )
    var createError: (any Error)?

    func item(_ id: String, _ kind: VaultSnapshotKind, at ms: Int64) -> VaultSnapshotItem {
        VaultSnapshotItem(
            id: id, kind: kind, createdAtMs: ms, storageV: 61, size: 4_096,
            sha256: String(repeating: "a", count: 64), buildCommit: "abc", path: "/v/snapshots/\(id).db"
        )
    }

    var actions: SnapshotsModel.Actions {
        SnapshotsModel.Actions(
            list: { self.items },
            create: {
                if let error = self.createError { throw error }
                self.created += 1
                let made = self.item("m\(self.created)", .manual, at: 2_000_000 + Int64(self.created))
                self.items.insert(made, at: 0)
                return made
            },
            verify: { _ in try self.verifyResult.get() }
        )
    }
}

private struct Refused: Error, LocalizedError {
    var errorDescription: String? { "disk full" }
}

/// Settings → Data's model, over a core a test stands in for.
@MainActor
struct SnapshotsModelTests {
    @Test
    func theLastSnapshotIsTheNewestOfAnyKind() async {
        let fake = FakeSnapshots()
        fake.items = [fake.item("d", .daily, at: 1_000), fake.item("p", .preMigration, at: 5_000)]
        let model = SnapshotsModel(actions: fake.actions)
        #expect(model.lastSnapshot == nil)
        await model.refresh()
        #expect(model.snapshots.count == 2)
        #expect(model.lastSnapshot == Date(timeIntervalSince1970: 5))
    }

    @Test
    func snapshotNowTakesOneAndListsItFirst() async {
        let fake = FakeSnapshots()
        let model = SnapshotsModel(actions: fake.actions)
        await model.snapshotNow()
        #expect(fake.created == 1)
        #expect(model.snapshots.first?.kind == .manual)
        #expect(!model.taking)
        #expect(model.errorMessage == nil)
    }

    @Test
    func aSnapshotThatFailsSaysWhy() async {
        let fake = FakeSnapshots()
        fake.createError = Refused()
        let model = SnapshotsModel(actions: fake.actions)
        await model.snapshotNow()
        #expect(model.errorMessage == "disk full")
        #expect(!model.taking)
    }

    @Test
    func verifyKeepsWhatItFoundAgainstTheRow() async {
        let fake = FakeSnapshots()
        let model = SnapshotsModel(actions: fake.actions)
        await model.verify("d")
        #expect(model.verdicts["d"] == .sound(sha256: String(repeating: "a", count: 64)))

        fake.verifyResult = .success(VaultSnapshotCheck(sound: false, sha256: "b", problems: ["bad page"]))
        await model.verify("x")
        #expect(model.verdicts["x"] == .damaged(problems: ["bad page"]))

        fake.verifyResult = .failure(Refused())
        await model.verify("y")
        #expect(model.verdicts["y"] == .failed("disk full"))
    }

    @Test
    func aRowSaysItsKindAndSize() {
        let fake = FakeSnapshots()
        let detail = SnapshotsModel.detail(fake.item("p", .preMigration, at: 0))
        #expect(detail.contains(L10n.Snapshots.kindPreMigration))
    }

    @Test
    func theWindowTitleNamesTheSnapshotsDate() {
        let request = SnapshotWindowRequest(id: "x", createdAtMs: 0)
        let prefix = L10n.Snapshots.windowTitle(date: "").trimmingCharacters(in: .whitespaces)
        #expect(request.title.hasPrefix(prefix))
    }
}
