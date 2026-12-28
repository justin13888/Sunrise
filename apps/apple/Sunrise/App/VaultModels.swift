import Foundation

/// Every view model an open vault needs, built once against one bridge.
///
/// Extracted so the two shells are only a *layout* apart. `VaultWindow` on
/// macOS and `VaultTabs` on iOS present the same models in a sidebar
/// and in a tab bar respectively; without this they would each declare the
/// same `@State` properties and the same constructions, and the
/// day another model arrived one of them would quietly not get it.
///
/// A class rather than a struct of `@State`s: the models are reference types
/// with their own observation, the shells hold this in a single `@State`, and
/// tearing it down and rebuilding is what a vault switch already does through
/// ``SessionModel``.
@MainActor
@Observable
final class VaultModels {
    let list: TaskListModel
    let capture: CaptureModel
    let browse: BrowseModel
    let search: SearchModel
    let calendar: CalendarModel
    /// The time preferences and the day schedule, which the calendar,
    /// Upcoming and Settings share.
    let time: TimePreferences
    let focus: FocusModel
    let routines: RoutineModel
    let review: ReviewModel
    let morning: MorningSummaryModel
    let evening: EndOfDayPlanModel
    /// The triage queue, which both shells present as a sheet.
    let triage: TriageModel
    /// Time away: the context shift in force.
    let shifts: ShiftModel
    /// "Plan My Day", which both shells present as a sheet.
    let planDay: PlanDayModel
    let undo: UndoModel
    /// Files that could not be added, told after their task's editor closed.
    let attachReports = AttachReports()
    /// What has access to this account, and the three signals about it that
    /// reached no user before #144.
    let devices: DeviceListModel
    /// This device's attachment cache and the network gate (ADR-0053 §5–§6),
    /// for Settings → Storage.
    let storage: AttachmentCacheModel
    /// The vault's snapshots, for Settings → Data.
    let snapshots: SnapshotsModel

    /// Per-device and vault-independent, so they are built here too rather
    /// than by each shell: settings, the sync banner and the saved-view list
    /// are the same objects whichever shell is drawing them.
    let settings = AppSettings()
    /// The signed-in account is handed in rather than built, and it is
    /// ``SessionModel/account``: one per process, not one per window or per
    /// vault. A model of its own here would be a second reader of the Keychain
    /// that never heard about a sign-out the Keychain refused (#276).
    let account: AccountModel
    let sync = SyncStatusModel()
    let savedViews = SavedViewsModel()
    /// What this build may edit here: the read-only banner and the edit
    /// actions it disables (ADR-0045 §8). Built here so both shells read one.
    let editGate = EditGateModel()

    private let bridge: CoreBridge

    init(bridge: CoreBridge, account: AccountModel) {
        self.bridge = bridge
        self.account = account
        list = TaskListModel(bridge: bridge)
        capture = CaptureModel(bridge: bridge)
        browse = BrowseModel(bridge: bridge)
        search = SearchModel(bridge: bridge)
        time = TimePreferences(bridge: bridge)
        calendar = CalendarModel(bridge: bridge, time: time)
        focus = FocusModel(bridge: bridge)
        routines = RoutineModel(bridge: bridge)
        review = ReviewModel(bridge: bridge)
        morning = MorningSummaryModel(bridge: bridge)
        evening = EndOfDayPlanModel(bridge: bridge)
        triage = TriageModel(bridge: bridge)
        shifts = ShiftModel(bridge: bridge)
        planDay = PlanDayModel(bridge: bridge)
        undo = UndoModel(bridge: bridge)
        devices = DeviceListModel(bridge: bridge)
        storage = AttachmentCacheModel(bridge: bridge)
        snapshots = SnapshotsModel(bridge: bridge)
    }
}

/// What a link that named an entity turned out to be.
///
/// Two cases because two exist: `EntityRef` covers twelve kinds, and the only
/// ones a `sunrise://entity/<id>` link is written for — by "Copy permalink"
/// (`docs/02-domain/identifiers.md`) and by a block reminder — are a Task and
/// a Block. Anything else resolves to nothing rather than to a screen picked
/// on its behalf.
enum EntityReveal: Equatable {
    case task(TaskItem)
    case block(BlockGridRow)
}

extension VaultModels {
    /// Presence moved: re-read every model a shell draws task rows from — the
    /// list, Search's results and the two briefs — so their "not actionable
    /// here" chips follow it. Both shells call this on
    /// ``PlaceMonitor/presenceRevision``; see
    /// ``TaskListModel/presenceChanged(to:)``.
    func presenceChanged(to revision: Int?) async {
        await list.presenceChanged(to: revision)
        await search.results.presenceChanged(to: revision)
        await morning.presenceChanged(to: revision)
        await evening.presenceChanged(to: revision)
    }

    /// Find the entity a link named, and put the screen it lives on in front
    /// of it.
    ///
    /// The second half is the part that was missing. ``DeepLink/destination``
    /// says which screen, and for a block that is the calendar — but the
    /// calendar opens on today, so revealing the block means moving the grid
    /// onto its day first. That is why this returns after a write to
    /// ``CalendarModel``: by the time the caller has the row, the screen
    /// behind it is already showing the right day.
    ///
    /// Split on the id's prefix rather than on the query's answer, which is
    /// the split ``DeepLink`` already makes when it decides which screen an
    /// entity lives on — one question, answered the same way in both places.
    func reveal(_ id: EntityRef) async -> EntityReveal? {
        if id.hasPrefix("blk_") {
            return await calendar.reveal(id).map(EntityReveal.block)
        }
        guard case let .task(item)? = try? await bridge.query(.entityById(id: id)) else {
            return nil
        }
        return .task(item)
    }
}
