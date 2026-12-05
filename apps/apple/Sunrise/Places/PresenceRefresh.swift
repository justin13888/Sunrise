import SwiftUI

/// Re-reads a shell's task lists whenever ``PlaceMonitor/presenceRevision``
/// moves, so "not actionable here" follows the user in and out of a required
/// place (#1349).
///
/// Presence is not a vault change, so no change-feed batch announces it and
/// no list's `follow()` re-reads for it. Both shells apply this once, beside
/// their other lifecycle tasks; ``VaultModels/presenceChanged(to:)`` decides
/// which lists that reaches and when a revision is new.
struct PresenceRefresh: ViewModifier {
    let models: VaultModels
    let monitor: PlaceMonitor?

    func body(content: Content) -> some View {
        content.task(id: monitor?.presenceRevision) {
            await models.presenceChanged(to: monitor?.presenceRevision)
        }
    }
}
