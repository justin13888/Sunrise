import AppIntents
import Foundation
import Testing

@testable import Sunrise

private typealias Surface = SystemSurfaceFixture

/// The vault refusing to open, as it does before the first unlock.
private struct VaultShut: Error {}

/// The two intents `mobile-ios.md` §Shortcuts and App Intents listed and the
/// app did not have — defer and stream-summary — and the stream entity both
/// the summary and the Focus filter pick from.
///
/// These pass the vault in. The ones that go through `perform()`, and so
/// through `IntentVault.override`, are in the extension of
/// ``IntentPerformTests`` below: that slot is process-wide, and a suite of its
/// own running beside that one would clear it under the other's feet — and
/// send an intent to the developer's real Keychain.
@MainActor
struct SystemIntentTests {
    // MARK: - Defer

    /// The plan is the seam's civil computation from the one the task had, the
    /// one a reminder's snooze buttons use: an all-day task put off to tomorrow
    /// is planned for tomorrow, and not for some minute of it.
    @Test
    func deferringKeepsTheKindOfThePlan() async throws {
        let vault = try await TestVault()
        let zone = TimeZone(identifier: "Europe/London") ?? .gmt
        let now = await vault.bridge.nowMs()
        let today = try todayCaptureScheduledAt(nowMs: now, tz: zone.identifier)
        let id = try await Surface.task("Water the plants", in: vault.bridge)
        var edit = TaskEdit()
        edit.setScheduledAt = today
        _ = try await vault.bridge.submit(.updateTask(id: id, edit: edit))

        let deferred = try await DeferTaskIntent.deferTask(
            id, span: .tomorrow, in: vault.bridge, timeZone: zone
        )

        let tomorrow = try deferTimeValue(scheduledAt: today, days: 1, nowMs: now, tz: zone.identifier)
        #expect(deferred.to == tomorrow)
        #expect(try await Surface.read(id, in: vault.bridge).scheduledAt == tomorrow)
        guard case .allDay = deferred.to else {
            Issue.record("an all-day plan became \(deferred.to)")
            return
        }
        #expect(
            DeferSpan.allCases.count == DeferSpan.caseDisplayRepresentations.count,
            "a case with no display name is a blank row in the Shortcuts picker"
        )
        await vault.bridge.shutdown()
    }

    @Test
    func deferringSaysWhereTheTaskWent() async throws {
        let vault = try await TestVault()
        let id = try await Surface.task("Call the bank", in: vault.bridge)
        let deferred = try await DeferTaskIntent.deferTask(id, span: .nextWeek, in: vault.bridge)
        #expect(deferred.message == "Deferred “Call the bank” to next week.")
        #expect(deferred.task.id == id)
        await vault.bridge.shutdown()
    }

    /// A finished task is refused rather than given a date: deferring it would
    /// be the automation reopening it by the back door.
    @Test
    func aFinishedTaskIsNotDeferred() async throws {
        let vault = try await TestVault()
        let id = try await Surface.task("Already done", in: vault.bridge)
        _ = try await vault.bridge.submit(.completeTask(id: id))
        await #expect(throws: IntentError.taskAlreadyFinished("Already done")) {
            _ = try await DeferTaskIntent.deferTask(id, span: .tomorrow, in: vault.bridge)
        }
        let item = try await Surface.read(id, in: vault.bridge)
        #expect(item.deferredCount == 0)
        await vault.bridge.shutdown()
    }

    @Test
    func deferringAVanishedTaskReportsIt() async throws {
        let vault = try await TestVault()
        let id = try await Surface.task("Gone", in: vault.bridge)
        _ = try await vault.bridge.submit(.deleteTask(id: id))
        await #expect(throws: IntentError.taskNotFound(id)) {
            _ = try await DeferTaskIntent.deferTask(id, span: .oneHour, in: vault.bridge)
        }
        await vault.bridge.shutdown()
    }

    // MARK: - Stream summary

    @Test
    func aStreamSummaryCountsAndNamesTheOpenTasks() async throws {
        let vault = try await TestVault()
        let errands = try await Surface.stream("Errands", in: vault.bridge)
        let work = try await Surface.stream("Work", in: vault.bridge)
        for title in ["Post the parcel", "Buy stamps", "Return the books", "Collect the keys"] {
            _ = try await Surface.task(title, stream: errands, in: vault.bridge)
        }
        let done = try await Surface.task("Already posted", stream: errands, in: vault.bridge)
        _ = try await vault.bridge.submit(.completeTask(id: done))
        _ = try await Surface.task("Not an errand", stream: work, in: vault.bridge)

        let report = try await StreamSummaryIntent.summarise(errands, in: vault.bridge)
        #expect(report.tasks.count == 4, "open tasks of that stream only")
        #expect(!report.tasks.map(\.title).contains("Already posted"))
        #expect(report.message.hasPrefix("4 tasks open in Errands: "))
        #expect(report.message.hasSuffix(", and 1 more."))
        await vault.bridge.shutdown()
    }

    @Test
    func anEmptyStreamStillSaysSomething() {
        #expect(StreamSummaryIntent.message(stream: "Garden", open: []) == "Nothing is open in Garden.")
        let one = [TaskEntity(id: "tsk_1", title: "Mow", isCompleted: false)]
        #expect(StreamSummaryIntent.message(stream: "Garden", open: one) == "1 task open in Garden: Mow.")
    }

    @Test
    func summarisingAVanishedStreamReportsIt() async throws {
        let vault = try await TestVault()
        await #expect(throws: IntentError.streamNotFound("str_gone")) {
            _ = try await StreamSummaryIntent.summarise("str_gone", in: vault.bridge)
        }
        await vault.bridge.shutdown()
    }

    /// An archived stream is in neither the picker nor the summary: scoping a
    /// Focus or a summary to it would point at a stream nothing is filed into.
    @Test
    func anArchivedStreamIsNotOffered() async throws {
        let vault = try await TestVault()
        let kept = try await Surface.stream("Garden", in: vault.bridge)
        let archived = try await Surface.stream("Old job", in: vault.bridge)
        var edit = StreamEdit()
        edit.archived = true
        _ = try await vault.bridge.submit(.updateStream(id: archived, edit: edit))

        guard case let .streams(listed) = try await vault.bridge.query(.streamList) else {
            Issue.record("expected the stream list")
            return
        }
        #expect(listed.contains { $0.id == archived && $0.archived }, "the core lists it, the lookup not")
        let offered = try await StreamLookup.all(in: vault.bridge).map(\.id)
        #expect(offered.contains(kept))
        #expect(!offered.contains(archived))
        await #expect(throws: IntentError.streamNotFound(archived)) {
            _ = try await StreamSummaryIntent.summarise(archived, in: vault.bridge)
        }
        await vault.bridge.shutdown()
    }

    /// Decision 9: when the vault cannot be opened — iOS resolving a Focus
    /// filter before the first unlock — the streams the filter was configured
    /// with are answered from its record, and anything it does not name still
    /// fails.
    @Test
    func aFocusFilterResolvesFromItsRecordWhenTheVaultIsShut() async throws {
        let (defaults, name) = Surface.scratchDefaults()
        let directory = Surface.scratchDirectory()
        defer {
            Surface.discard(name)
            try? FileManager.default.removeItem(at: directory)
        }
        let store = FocusFilterStore(directory: directory, defaults: defaults)
        store.apply([(id: "str_work", name: "Work")])

        let found = try await StreamEntityQuery.resolve(["str_work", "str_gone"], remembering: store) {
            throw VaultShut()
        }
        #expect(found == [StreamEntity(id: "str_work", name: "Work")])

        await #expect(throws: VaultShut.self) {
            _ = try await StreamEntityQuery.resolve(["str_gone"], remembering: store) { throw VaultShut() }
        }

        // An open vault is the answer, whatever the record says.
        let read = try await StreamEntityQuery.resolve(["str_work"], remembering: store) {
            [StreamEntity(id: "str_work", name: "Work, renamed")]
        }
        #expect(read.map(\.name) == ["Work, renamed"])
    }

    @Test
    func theNewErrorsReadAsSentences() {
        for error in [IntentError.streamNotFound("str_1"), .taskAlreadyFinished("Mow")] {
            #expect(String(localized: error.localizedStringResource).count > 10)
        }
    }
}

/// The new intents and the stream query, run through the App Intents surface
/// itself — inside ``IntentPerformTests``, whose `.serialized` trait is what
/// keeps every user of `IntentVault.override` from running at once.
extension IntentPerformTests {
    /// Run through `perform()`: the write is the same `DeferTaskTo` the row's
    /// Defer menu sends, so the task gets the new date *and* its deferral count
    /// goes up.
    @Test
    func deferringThroughTheIntentMovesTheTaskAndCountsIt() async throws {
        let vault = try await TestVault()
        defer { IntentVault.override = nil }
        IntentVault.override = vault.bridge

        let id = try await Surface.task("Renew the passport", in: vault.bridge)
        let entity = TaskEntity(id: id, title: "Renew the passport", isCompleted: false)
        _ = try await DeferTaskIntent(task: entity, span: .tomorrow).perform()

        let item = try await Surface.read(id, in: vault.bridge)
        let now = await vault.bridge.nowMs()
        #expect(item.deferredCount == 1)
        let plan = try #require(item.scheduledAt)
        #expect(timeValueMs(value: plan, tz: TimeZone.current.identifier) > Int64(now), "into the future")
        await vault.bridge.shutdown()
    }

    @Test
    func aStreamSummaryAnswersThroughPerform() async throws {
        let vault = try await TestVault()
        defer { IntentVault.override = nil }
        IntentVault.override = vault.bridge

        let errands = try await Surface.stream("Errands", in: vault.bridge)
        _ = try await Surface.task("Post the parcel", stream: errands, in: vault.bridge)
        _ = try await StreamSummaryIntent(stream: StreamEntity(id: errands, name: "Errands")).perform()
        await vault.bridge.shutdown()
    }

    /// Streams are found by id, by typed name, and listed for a picker — the
    /// last one opening the vault, unlike tasks, because a Focus filter's
    /// stream picker has nothing else to offer.
    @Test
    func streamsAreFoundByIdByNameAndBySuggestion() async throws {
        let vault = try await TestVault()
        defer { IntentVault.override = nil }
        IntentVault.override = vault.bridge

        let errands = try await Surface.stream("Errands", in: vault.bridge)
        _ = try await Surface.stream("Work", in: vault.bridge)

        let query = StreamEntityQuery()
        #expect(try await query.entities(for: [errands, "str_gone"]).map(\.name) == ["Errands"])
        #expect(try await query.entities(matching: "err").map(\.id) == [errands])
        let suggested = try await query.suggestedEntities().map(\.name)
        #expect(suggested.contains("Errands") && suggested.contains("Work"))
        await vault.bridge.shutdown()
    }
}
