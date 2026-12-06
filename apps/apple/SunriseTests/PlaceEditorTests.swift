import Foundation
import Testing

@testable import Sunrise

/// The Place editor's writes, the "here now" sheet's reads, the `place_arrival`
/// switch, and the link that opens the sheet.
@MainActor
struct PlaceEditorTests {
    private func place(latE7: Int32 = 10, label: String? = "Main St") -> PlaceItem {
        PlaceItem(
            id: "plc_01HZX4T7Q0000000000000000Z",
            createdAt: 0, updatedAt: 0,
            name: "Gym", latE7: latE7, lonE7: 20, radiusM: 150,
            addressLabel: label, deleted: false
        )
    }

    @Test
    func aNewPlaceNeedsANameAndAPointAndIsWrittenInFixedPoint() {
        let editor = PlaceEditorModel()
        #expect(!editor.canSave)
        editor.name = "  Office "
        #expect(!editor.canSave, "no point picked yet")
        editor.pick(latitude: 43.6532, longitude: -79.3832)

        guard case let .createPlace(draft)? = editor.command() else {
            Issue.record("expected a create")
            return
        }
        #expect(draft.name == "Office")
        #expect(draft.latE7 == 436_532_000 && draft.lonE7 == -793_832_000)
        #expect(draft.radiusM == placeRadiusBounds().defaultM)
        #expect(draft.addressLabel == nil)
    }

    @Test
    func anEditWritesOnlyWhatChangedAndClearsTheLabelWhenEmptied() {
        let editor = PlaceEditorModel(editing: place())
        #expect(editor.command() == nil, "nothing changed")

        editor.addressLabel = ""
        editor.radiusM = 300
        guard case let .updatePlace(id, edit)? = editor.command() else {
            Issue.record("expected an update")
            return
        }
        #expect(id == place().id)
        #expect(edit.radiusM == 300 && edit.clearAddressLabel)
        #expect(edit.name == nil && edit.latE7 == nil && edit.lonE7 == nil && edit.addressLabel == nil)
    }

    @Test
    func aSearchResultBringsItsOwnTextAndAnOutOfRangePointCannotSave() {
        let editor = PlaceEditorModel()
        editor.choose(name: "Corner Gym", address: "1 Main St", latitude: 1, longitude: 2)
        #expect(editor.name == "Corner Gym" && editor.addressLabel == "1 Main St")
        editor.pick(latitude: 91, longitude: 0)
        #expect(!editor.canSave)
        editor.pick(latitude: 1, longitude: 2)
        editor.radiusM = 10
        #expect(!editor.canSave, "below the core's 50 m floor")
    }

    /// The fixed point is the core's (`places::editor`); this pins that the
    /// position the OS reports is converted through it.
    @Test
    func aPositionIsConvertedThroughTheCoresFixedPoint() {
        #expect(ApproxPosition(latitude: 0.000_000_06, longitude: -180)
            == ApproxPosition(latE7: 1, lonE7: -1_800_000_000))
        #expect(placeDegrees(e7: 436_532_000) == 43.6532)
    }

    /// Saving through the sheet's model writes the place and reads it back.
    @Test
    func theSheetSavesAPlaceAndListsItWithItsTaskCount() async throws {
        let vault = try await TestVault()
        let model = HereNowModel(bridge: vault.bridge, monitor: nil)
        let editor = PlaceEditorModel()
        editor.name = "Gym"
        editor.pick(latitude: 1, longitude: 2)

        #expect(await model.save(editor))

        #expect(model.places.map(\.name) == ["Gym"])
        #expect(model.hereNow.isEmpty)
        #expect(model.errorMessage == nil)
        let gym = try #require(model.places.first)
        await model.delete(gym)
        #expect(model.places.isEmpty)
        await vault.bridge.shutdown()
    }

    @Test
    func theHereLinkOpensThePlacesSheet() throws {
        let url = try #require(URL(string: "sunrise://here"))
        let link = try #require(DeepLink(url: url))
        #expect(link == .hereNow)
        #expect(link.sheet == .places)
        #expect(link.destination == nil)
        #expect(link.url.flatMap(DeepLink.init(url:)) == .hereNow)
    }

    /// `place_arrival` is off by default: an arrival posts nothing until the
    /// switch is turned on, and then posts at once under its one identifier.
    @Test
    func anArrivalPostsOnlyOnceItsSwitchIsOn() async throws {
        let vault = try await TestVault()
        let name = "sunrise-tests-\(UUID().uuidString)"
        defer { UserDefaults.standard.removePersistentDomain(forName: name) }
        let defaults = try #require(UserDefaults(suiteName: name))
        let center = FakeNotificationCenter()
        let scheduler = ReminderScheduler(
            bridge: vault.bridge,
            preferences: NotificationPreferences(defaults: defaults),
            center: center,
            route: { _ in }
        )
        await scheduler.start()
        scheduler.stopObservingTimeChanges()
        let created = try await vault.bridge.submit(.createTask(draft: TaskDraftIn(
            title: "Stretch", body: nil, streamId: nil, contexts: [], priority: nil,
            energy: nil, estimatedDurationS: nil, scheduledAt: nil, dueAt: nil,
            schedulingConstraints: [], assignee: nil, reminderLeadS: nil
        )))
        guard case let .task(stretch) = try await vault.bridge.query(.entityById(id: created.entity)) else {
            Issue.record("expected the task")
            return
        }
        let arrival = PlaceArrival(placeName: "Gym", tasks: [stretch])

        await scheduler.postPlaceArrival(arrival)
        #expect(await center.scheduled.filter { $0.identifier == PlaceArrival.identifier }.isEmpty)

        await scheduler.setKind(.placeArrival, enabled: true)
        await scheduler.postPlaceArrival(arrival)
        let posted = await center.scheduled.filter { $0.identifier == PlaceArrival.identifier }
        #expect(posted.count == 1)
        #expect(posted.first?.postsWhenDue == true)
        #expect(posted.first?.title == L10n.Places.arrivalTitle(place: "Gym"))
        #expect(posted.first?.body == "Stretch")
        await vault.bridge.shutdown()
    }
}
