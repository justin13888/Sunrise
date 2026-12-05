import Foundation

/// "Here now" and the place catalogue, for the Places sheet.
///
/// Every answer is the core's, read now: `here_now` for the tasks, the
/// catalogue from `Query::Places`, and `place_requirements` for the tasks a
/// `hard` requirement marks "not actionable here". Nothing is cached past a
/// refresh, because presence moves without the change feed hearing of it;
/// ``PlaceMonitor/presenceRevision`` is what the view refreshes on.
@MainActor
@Observable
final class HereNowModel {
    /// Open tasks whose place requirement is satisfied here.
    private(set) var hereNow: [TaskItem] = []
    /// Every live place, by name.
    private(set) var places: [PlaceItem] = []
    /// Tasks whose `hard` requirement is known violated: shown as "not
    /// actionable here", never blocked.
    private(set) var notActionableHere: Set<EntityRef> = []
    /// How many open tasks name each place.
    private(set) var taskCounts: [String: Int] = [:]
    private(set) var errorMessage: String?

    let bridge: CoreBridge
    /// The region manager, or `nil` where there is none (a test, a preview).
    let monitor: PlaceMonitor?

    init(bridge: CoreBridge, monitor: PlaceMonitor?) {
        self.bridge = bridge
        self.monitor = monitor
    }

    /// Read everything again.
    func refresh() async {
        do {
            let here = try await bridge.hereNow()
            let places = try await bridge.places()
            let requirements = try await bridge.placeRequirements()
            self.hereNow = here
            self.places = places
            notActionableHere = Set(requirements.filter(\.notActionableHere).map(\.task))
            var counts: [String: Int] = [:]
            for requirement in requirements {
                for place in Set(requirement.places) { counts[place, default: 0] += 1 }
            }
            taskCounts = counts
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    /// Write a new place or an edit, then re-select regions and refresh.
    func save(_ editor: PlaceEditorModel) async -> Bool {
        guard let command = editor.command() else { return true }
        do {
            _ = try await bridge.submit(command)
        } catch {
            errorMessage = error.localizedDescription
            return false
        }
        await changed()
        return true
    }

    /// Delete a place. A task naming it keeps the ref, which reads unknown.
    func delete(_ place: PlaceItem) async {
        do {
            _ = try await bridge.submit(.deletePlace(id: place.id))
        } catch {
            errorMessage = error.localizedDescription
            return
        }
        await changed()
    }

    private func changed() async {
        await monitor?.reconcile()
        await refresh()
    }
}
